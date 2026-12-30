//! Offline CLI and live signer configuration checks using disposable keys.
use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
};

const PASSWORD: &str = "RILLPAY_EXECUTOR_KEYSTORE_PASSWORD";
const PASSWORD_FILE: &str = "RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE";
const STORE: &str = "RILLPAY_EXECUTOR_KEYSTORE_FILE";
const SECRET: &str = "  test-only passphrase  ";
const OTHER: &str = "0x0000000000000000000000000000000000000000";

fn cli(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rillpay"));
    cmd.env_clear()
        .current_dir(dir)
        .stdin(Stdio::null())
        .args(args);
    cmd
}

fn verify(dir: &Path) -> Command {
    let mut cmd = cli(
        dir,
        &[
            "contracts",
            "verify",
            "--file",
            "missing",
            "--executor",
            OTHER,
        ],
    );
    cmd.env("RILLPAY_STATE_DIR", dir);
    cmd
}

fn check(cmd: &mut Command, error: Option<&str>) -> Result<Output> {
    let out = cmd.output()?;
    for bytes in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(SECRET.trim()) && !text.contains(&format!("{:064x}", 1)));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    match error {
        Some(message) => assert!(
            !out.status.success() && stderr.contains(message),
            "{stderr}"
        ),
        None => assert!(out.status.success(), "{stderr}"),
    }
    Ok(out)
}

fn private(path: &Path, contents: &str) -> Result<()> {
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[test]
fn default_keystore_preserves_password_whitespace_and_never_overwrites() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    private(&dir.join("password"), &format!("{SECRET}\r\n"))?;
    let new = || {
        let mut cmd = cli(dir, &["keystore", "new", "--output", "executor.json"]);
        cmd.env(PASSWORD_FILE, "password");
        cmd
    };
    let path = dir.join("executor.json");
    check(&mut new(), None)?;
    let original = fs::read_to_string(&path)?;
    assert!(!original.contains(&format!("{:064x}", 1)) && !original.contains(SECRET.trim()));
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    let mut store: Value = serde_json::from_str(&original)?;
    assert_eq!(store["version"], 3);
    assert_eq!(store["crypto"]["cipher"], "aes-128-ctr");
    check(&mut new(), Some("overwrite"))?;
    assert_eq!(fs::read_to_string(&path)?, original);
    // This mismatch occurs before reading the handoff and proves the default signer was loaded.
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("Executor key mismatch"),
    )?;
    check(&mut verify(dir), Some(PASSWORD_FILE))?;
    check(verify(dir).env(PASSWORD, "wrong"), Some("Cannot unlock"))?;
    let mut tampered = store.clone();
    tampered["address"] = OTHER.into();
    fs::write(&path, serde_json::to_vec(&tampered)?)?;
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("Keystore address mismatch"),
    )?;
    store["version"] = 2.into();
    fs::write(&path, serde_json::to_vec(&store)?)?;
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("Invalid Ethereum V3"),
    )?;
    store["version"] = 3.into();
    store["crypto"]["kdfparams"]["dklen"] = 1.into();
    fs::write(&path, serde_json::to_vec(&store)?)?;
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("Invalid Ethereum V3"),
    )?;
    Ok(())
}

#[test]
fn new_and_address_work_offline_and_enforce_private_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let new = || cli(dir, &["keystore", "new", "--output", "keys/gas.json"]);
    check(&mut new(), Some("terminal"))?;
    check(new().env(PASSWORD, ""), Some("empty"))?;
    check(
        new().env(PASSWORD, SECRET).env(PASSWORD_FILE, "pass"),
        Some("only one"),
    )?;
    let out = check(new().env(PASSWORD, SECRET), None)?;
    let created: Value = serde_json::from_slice(&out.stdout)?;
    let out = check(
        cli(dir, &["keystore", "address", "--path", "keys/gas.json"]).env(PASSWORD, SECRET),
        None,
    )?;
    let verified: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(created["address"], verified["address"]);
    let mut cmd = verify(dir);
    cmd.env(STORE, "keys/gas.json").env(PASSWORD_FILE, "pass");
    let file = dir.join("pass");
    private(&file, SECRET)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    check(&mut cmd, Some("chmod 600"))?;
    private(&file, "\n")?;
    check(&mut cmd, Some("empty"))?;
    private(&file, SECRET)?;
    check(&mut cmd, Some("Executor key mismatch"))?;
    fs::set_permissions(dir.join("keys/gas.json"), fs::Permissions::from_mode(0o644))?;
    check(&mut cmd, Some("chmod 600"))?;
    Ok(())
}

#[test]
fn ignores_legacy_settings_and_rejects_plaintext_or_conflicting_sources() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    // No signer configured is still valid. Stop at an intentionally invalid handoff.
    fs::write(dir.join("missing"), "")?;
    check(&mut verify(dir), Some("EOF while parsing"))?;
    let plaintext = format!("{:064x}", 1);
    private(&dir.join("executor.key"), &plaintext)?;
    private(&dir.join("custom.key"), &plaintext)?;
    check(&mut verify(dir), Some("EOF while parsing"))?;
    check(
        verify(dir).env("RILLPAY_EXECUTOR_KEY_FILE", "custom.key"),
        Some("EOF while parsing"),
    )?;
    check(
        verify(dir)
            .env(STORE, "file")
            .env("RILLPAY_EXECUTOR_KMS", "aws:alias/test"),
        Some("not both"),
    )?;
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("without an executor keystore"),
    )?;
    private(&dir.join("executor.json"), &plaintext)?;
    check(
        verify(dir).env(PASSWORD, SECRET),
        Some("Invalid Ethereum V3"),
    )?;
    Ok(())
}
