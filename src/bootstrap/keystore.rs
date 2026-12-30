//! Offline executor management and non-interactive Ethereum V3 unlocking.
use alloy::{primitives::Address, signers::local::PrivateKeySigner};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, IsTerminal, Read},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const PASSWORD: &str = "RILLPAY_EXECUTOR_KEYSTORE_PASSWORD";
const PASSWORD_FILE: &str = "RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE";

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create a fresh executor and print its public address.
    New {
        #[arg(long)]
        output: PathBuf,
    },
    /// Decrypt a keystore and print the signer's public address.
    Address {
        #[arg(long)]
        path: PathBuf,
    },
}

fn private_file(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let file = fs::File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o077 == 0,
        "{} must be a private regular file (chmod 600)",
        path.display()
    );
    const MAX_FILE_BYTES: u64 = 1024 * 1024;
    ensure!(
        metadata.len() <= MAX_FILE_BYTES,
        "Credential file is too large"
    );
    let mut data = Zeroizing::new(Vec::with_capacity(metadata.len() as usize));
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= MAX_FILE_BYTES,
        "Credential file is too large"
    );
    Ok(data)
}

fn env_password() -> Option<Zeroizing<Vec<u8>>> {
    env::var_os(PASSWORD).map(|value| Zeroizing::new(value.into_encoded_bytes()))
}

pub(super) fn password_configured() -> bool {
    env::var_os(PASSWORD_FILE).is_some() || env_password().is_some()
}

fn prompt(message: &str) -> Result<Zeroizing<String>> {
    ensure!(
        io::stdin().is_terminal(),
        "Hidden input requires a terminal"
    );
    Ok(Zeroizing::new(rpassword::prompt_password(message)?))
}

fn configured_password() -> Result<Option<Zeroizing<Vec<u8>>>> {
    let mut secret = env_password();
    if let Some(path) = env::var_os(PASSWORD_FILE) {
        ensure!(
            secret.is_none(),
            "Set only one of {PASSWORD} and {PASSWORD_FILE}"
        );
        let mut bytes = private_file(Path::new(&path))?;
        // Remove one line ending while preserving all other password bytes.
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        secret = Some(bytes);
    }
    ensure!(
        secret.as_ref().is_none_or(|s| !s.is_empty()),
        "Keystore password must not be empty"
    );
    Ok(secret)
}

fn cli_password(confirm: bool) -> Result<Zeroizing<Vec<u8>>> {
    if let Some(secret) = configured_password()? {
        return Ok(secret);
    }
    let first = prompt("Keystore password: ")?;
    ensure!(!first.is_empty(), "Keystore password must not be empty");
    if confirm {
        let second = prompt("Confirm keystore password: ")?;
        ensure!(first == second, "Keystore passwords do not match");
    }
    Ok(Zeroizing::new(first.as_bytes().to_vec()))
}

// Validate the V3 envelope before the library indexes the IV and derived key.
// Limit KDF work and memory before processing an operator-supplied file.
fn parse(bytes: &[u8]) -> Result<web3_keystore::KeyStore> {
    let invalid = "Invalid Ethereum V3 executor keystore";
    let value: Value = serde_json::from_slice(bytes).ok().context(invalid)?;
    let crypto = &value["crypto"];
    let params = &crypto["kdfparams"];
    ensure!(
        value["version"] == 3
            && crypto["cipher"] == "aes-128-ctr"
            && crypto["cipherparams"]["iv"]
                .as_str()
                .is_some_and(|s| s.len() == 32)
            && crypto["ciphertext"].as_str().is_some_and(|s| s.len() == 64)
            && crypto["mac"].as_str().is_some_and(|s| s.len() == 64)
            && params["dklen"]
                .as_u64()
                .is_some_and(|n| (32..=64).contains(&n)),
        "{invalid}"
    );
    let valid = match crypto["kdf"].as_str() {
        Some("scrypt") => {
            let n = params["n"].as_u64().context(invalid)?;
            let r = params["r"].as_u64().context(invalid)?;
            let p = params["p"].as_u64().context(invalid)?;
            params.get("c").is_none()
                && n > 1
                && n.is_power_of_two()
                && r > 0
                && p > 0
                // scrypt allocates 128 * r * (n + p + 1) bytes.
                && r.saturating_mul(n.saturating_add(p).saturating_add(1)) <= 1 << 22
                && n * r * p <= 1 << 24
        }
        Some("pbkdf2") => {
            params["prf"] == "hmac-sha256"
                && params["c"]
                    .as_u64()
                    .is_some_and(|c| (1..=10_000_000).contains(&c))
                && params.get("n").is_none()
        }
        _ => false,
    };
    ensure!(valid, "Unsupported Ethereum V3 keystore KDF parameters");
    serde_json::from_value(value).ok().context(invalid)
}

fn decrypt(path: &Path, secret: &[u8]) -> Result<PrivateKeySigner> {
    let store = parse(&private_file(path)?)?;
    let key = Zeroizing::new(
        web3_keystore::decrypt(&store, secret)
            .context("Cannot unlock executor keystore. Check the file and password")?,
    );
    let signer = PrivateKeySigner::from_slice(&key)
        .ok()
        .context("Invalid executor key")?;
    if let Some(address) = store.address {
        ensure!(
            address.parse::<Address>().ok() == Some(signer.address()),
            "Keystore address mismatch"
        );
    }
    Ok(signer)
}

pub(super) fn unlock(path: &Path) -> Result<PrivateKeySigner> {
    let secret = configured_password()?.with_context(|| {
        format!("Set {PASSWORD_FILE} or {PASSWORD} to unlock the executor keystore")
    })?;
    decrypt(path, &secret)
}

fn save(output: &Path, signer: &PrivateKeySigner) -> Result<()> {
    ensure!(
        !output.try_exists()?,
        "Refusing to overwrite an existing keystore"
    );
    let secret = cli_password(true)?;
    let bytes = Zeroizing::new(signer.to_bytes().0);
    let store = web3_keystore::encrypt(
        &mut rand::thread_rng(),
        bytes.as_slice(),
        secret.as_slice(),
        Some(alloy::hex::encode(signer.address())),
        None,
    )
    .context("Cannot encrypt the executor keystore")?;

    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut tmp, &store)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(output)
        .context("Cannot save executor keystore without overwriting")?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn run(command: Command) -> Result<()> {
    let (status, path, address) = match command {
        Command::New { output } => {
            let signer = PrivateKeySigner::random();
            save(&output, &signer)?;
            ("created", output, signer.address())
        }
        Command::Address { path } => {
            let signer = decrypt(&path, &cli_password(false)?)?;
            ("verified", path, signer.address())
        }
    };
    println!(
        "{}",
        json!({ "status": status, "address": address.to_checksum(None), "keystore": path.display().to_string() })
    );
    Ok(())
}
