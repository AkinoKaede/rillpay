use super::{registry::operator_id, transport};
use crate::{App, storage::entity::rpc_nodes as nodes};
use anyhow::{Context, Result, ensure};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};

pub fn key(path: &std::path::Path) -> Result<LessSafeKey> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if !path.exists() {
        let temp = path.with_extension(uuid::Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&rand::random::<[u8; 32]>())?;
        file.sync_all()?;
        let linked = std::fs::hard_link(&temp, path);
        std::fs::remove_file(temp)?;
        if !path.exists() {
            linked?;
        }
    }
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, &std::fs::read(path)?)
            .ok()
            .context("INVALID_RPC_KEY")?,
    ))
}

pub(crate) fn seal(key: &LessSafeKey, url: &str, value: &str) -> Result<Vec<u8>> {
    let nonce = rand::random::<[u8; 12]>();
    let mut bytes = value.as_bytes().to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(url),
        &mut bytes,
    )
    .ok()
    .context("RPC_KEY_ERROR")?;
    Ok([nonce.as_slice(), &bytes].concat())
}

pub(crate) fn open(key: &LessSafeKey, url: &str, mut data: Vec<u8>) -> Result<String> {
    let (nonce, body) = data.split_at_mut_checked(12).context("RPC_KEY_ERROR")?;
    let bytes = key
        .open_in_place(
            Nonce::try_assume_unique_for_key(nonce)
                .ok()
                .context("RPC_KEY_ERROR")?,
            Aad::from(url),
            body,
        )
        .ok()
        .context("RPC_KEY_ERROR")?;
    Ok(String::from_utf8(bytes.to_vec())?)
}

/// The full address is sealed under its own label, so it cannot be read back
/// as the credential of the same endpoint.
pub(crate) fn address_label(url: &str) -> String {
    format!("address:{url}")
}

pub(crate) fn address(app: &App, node: &nodes::Model) -> Result<url::Url> {
    if node.source == "operator" {
        return app
            .networks
            .get(node.chain)?
            .deployed()
            .find(|url| operator_id(url) == node.url)
            .cloned()
            .context("NOT_FOUND");
    }
    match node.secret_url.clone() {
        Some(data) => {
            let raw = open(&app.rpc_key, &address_label(&node.url), data)?;
            transport::parse(&raw)
        }
        None => transport::normalize(&node.url),
    }
}

pub(crate) fn credential(app: &App, node: &nodes::Model) -> Result<Option<String>> {
    node.credential
        .clone()
        .map(|data| open(&app.rpc_key, &node.url, data))
        .transpose()
}

/// Address and client of an endpoint that takes part in payment reads.
pub(crate) fn live_client(app: &App, node: &nodes::Model) -> Result<(reqwest::Client, url::Url)> {
    let url = address(app, node)?;
    ensure!(url.scheme() == "https", "RPC_HTTPS_REQUIRED");
    Ok((transport::live(credential(app, node)?.as_deref())?, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_address_cannot_be_opened_as_a_credential() {
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &[7; 32]).unwrap());
        let shown = "https://node.example/key-00000000";
        let sealed = seal(&key, &address_label(shown), "https://node.example/secret").unwrap();
        assert!(open(&key, shown, sealed.clone()).is_err());
        assert_eq!(
            open(&key, &address_label(shown), sealed).unwrap(),
            "https://node.example/secret"
        );
    }
}
