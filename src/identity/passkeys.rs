//! Passkeys as stored on an account, with the details its owner sees.
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use webauthn_rs::prelude::Passkey;

pub const LIMIT: usize = 16;

#[derive(Serialize, Deserialize)]
pub struct Stored {
    pub name: Option<String>,
    pub created: Option<DateTime<Utc>>,
    pub used: Option<DateTime<Utc>>,
    pub key: Passkey,
}

/// Reads an account's passkeys. Entries saved before passkeys had names are the bare credential.
pub fn load(account: &Value) -> Result<Vec<Stored>> {
    account["passkeys"]
        .as_array()
        .context("LOGIN_FAILED")?
        .iter()
        .map(|entry| {
            Ok(if entry.get("key").is_some() {
                Stored::deserialize(entry)?
            } else {
                Stored {
                    name: None,
                    created: None,
                    used: None,
                    key: Passkey::deserialize(entry)?,
                }
            })
        })
        .collect()
}

pub fn label(value: &str) -> Result<&str> {
    let name = value.trim();
    ensure!(
        (1..=64).contains(&name.chars().count()) && !name.chars().any(char::is_control),
        "INVALID_PASSKEY_NAME"
    );
    Ok(name)
}

pub fn describe(entry: &Stored) -> Value {
    json!({
        "id": entry.key.cred_id(),
        "name": entry.name,
        "created": entry.created,
        "used": entry.used,
        "synced": json!(entry.key)["cred"]["backup_state"] == true,
    })
}
