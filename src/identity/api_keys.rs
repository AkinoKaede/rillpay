use crate::{
    App, ErrorCode,
    identity::hierarchy,
    storage::entity::admin_api_keys,
    types::{AuthMethod, AuthUser},
};
use anyhow::{Context, Result, ensure};
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::Utc;
use ring::hmac;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, sea_query::Expr};
use std::net::IpAddr;

pub const KEY_PREFIX: &str = "rpk_";

/// Atomically loads or creates a 32-byte HMAC key with mode 0600 for Admin API key digests.
pub fn hmac_key(path: &std::path::Path) -> Result<hmac::Key> {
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
    let secret = std::fs::read(path)?;
    ensure!(secret.len() >= 32, "INVALID_ADMIN_KEY_HMAC");
    Ok(hmac::Key::new(hmac::HMAC_SHA256, &secret))
}

pub fn digest(key: &hmac::Key, raw: &str) -> String {
    let tag = hmac::sign(key, raw.as_bytes());
    B64.encode(tag.as_ref())
}

pub fn generate_raw_token() -> String {
    format!("{KEY_PREFIX}{}", B64.encode(rand::random::<[u8; 32]>()))
}

pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get("authorization")?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

pub async fn authenticate(app: &App, raw: &str, ip: Option<IpAddr>) -> Result<AuthUser> {
    ensure!(raw.starts_with(KEY_PREFIX), ErrorCode::Unauthorized);
    let key_digest = digest(&app.admin_key_hmac, raw);
    let key_row = admin_api_keys::Entity::find()
        .filter(admin_api_keys::Column::Digest.eq(&key_digest))
        .one(&app.db)
        .await?
        .context(ErrorCode::Unauthorized)?;

    ensure!(!key_row.revoked, ErrorCode::Unauthorized);
    let now = Utc::now();
    if let Some(expires_at) = key_row.expires_at {
        ensure!(expires_at.to_utc() > now, ErrorCode::Unauthorized);
    }
    if let Some(allowlist) = &key_row.ip_allowlist
        && !allowlist.is_null()
        && let Some(client_ip) = ip
    {
        ensure!(
            crate::client_ip::ClientIp(client_ip).allowed(allowlist),
            ErrorCode::IpNotAllowed
        );
    }

    let scopes: Vec<String> = key_row.scopes.as_array().map_or_else(Vec::new, |items| {
        items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    });
    ensure!(!scopes.is_empty(), ErrorCode::Unauthorized);

    let catalog = app.roles.get(&app.db).await?;
    let (leaf, auth_user) = hierarchy::resolve_auth_user(
        &app.db,
        &catalog,
        &key_row.user_name,
        scopes,
        AuthMethod::ApiKey {
            id: key_row.id.clone(),
        },
    )
    .await?;
    ensure!(leaf.api_key_enabled, ErrorCode::Unauthorized);

    // Throttle `last_used_at` writes to at most once per minute per key.
    let should_touch = key_row
        .last_used_at
        .is_none_or(|prev| now - prev.to_utc() >= chrono::Duration::seconds(60));
    if should_touch {
        let _ = admin_api_keys::Entity::update_many()
            .col_expr(
                admin_api_keys::Column::LastUsedAt,
                Expr::val(chrono::DateTime::<chrono::FixedOffset>::from(now)),
            )
            .filter(admin_api_keys::Column::Id.eq(&key_row.id))
            .exec(&app.db)
            .await;
    }

    Ok(auth_user)
}

pub async fn revoke_for_users<C: ConnectionTrait>(conn: &C, names: &[String]) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    admin_api_keys::Entity::update_many()
        .col_expr(admin_api_keys::Column::Revoked, Expr::val(true))
        .filter(admin_api_keys::Column::UserName.is_in(names.iter().cloned()))
        .filter(admin_api_keys::Column::Revoked.eq(false))
        .exec(conn)
        .await?;
    Ok(())
}
