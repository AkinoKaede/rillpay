use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rand::distributions::{Alphanumeric, DistString};
use serde_json::Value;
use std::time::Duration;

/// Sleep for `duration`, waking immediately and returning `true` once shutdown is requested.
pub async fn sleep_or_stop(
    duration: Duration,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> bool {
    if *stop.borrow() {
        return true;
    }
    tokio::select! {
        biased;
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
        () = tokio::time::sleep(duration) => *stop.borrow(),
    }
}

const ID_SUFFIX_LEN: usize = 24;

pub fn id(prefix: &str) -> String {
    let suffix = Alphanumeric.sample_string(&mut rand::thread_rng(), ID_SUFFIX_LEN);
    format!("{prefix}_{suffix}")
}

pub fn valid_id(value: &str, prefixes: &[&str]) -> bool {
    value.split_once('_').is_some_and(|(prefix, suffix)| {
        prefixes.contains(&prefix)
            && suffix.len() == ID_SUFFIX_LEN
            && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// The application created with a new installation.
pub const DEFAULT_APPLICATION: &str = "default";

pub fn is_application_id(value: &str) -> bool {
    value == DEFAULT_APPLICATION || valid_id(value, &["app"])
}

pub fn is_order_id(value: &str) -> bool {
    valid_id(value, &["pay", "dep"])
}

pub fn key() -> String {
    B64.encode(rand::random::<[u8; 32]>())
}
pub fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    checked_field(v[k].as_str())
}
pub(crate) fn checked_field(value: Option<&str>) -> Result<&str> {
    value
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .context("INVALID_INPUT")
}
pub async fn bounded_json(response: reqwest::Response, max: usize) -> Result<Value> {
    Ok(serde_json::from_slice(
        &bounded_bytes(response, max).await?,
    )?)
}
pub(crate) async fn bounded_bytes(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // Request URLs can contain credentials, so errors never carry them.
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(bytes.len() + chunk.len() <= max, "RESPONSE_TOO_LARGE");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_ids_require_the_current_prefix_and_suffix() {
        for prefix in ["pay", "dep"] {
            let value = id(prefix);
            assert_eq!(value.len(), 28);
            assert!(is_order_id(&value));
        }
        assert!(!is_order_id("PAY-Z8QR-DYDH-RWAE"));
        assert!(!is_order_id("pay_z8qrdydhrwae"));
        assert!(!is_order_id("pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Z-"));
        assert!(!is_order_id(&id("app")));
    }
}
