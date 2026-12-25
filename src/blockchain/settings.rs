//! Per-network settings an owner can change while the gateway runs.
use super::{networks::Managed, pool, scanner};
use crate::{
    App,
    networks::{self, Endpoint},
    storage::entity::{rpc_networks as chains, rpc_nodes as nodes},
};
use anyhow::{Context, Result, ensure};
use chains::Column as C;
use nodes::Column as N;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, Set};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, PoisonError, atomic::Ordering},
    time::Duration,
};

/// Allowed time between two head samples, in milliseconds.
const POLL_RANGE: std::ops::RangeInclusive<i64> = 900..=60_000;
const NAME_LENGTH: usize = 40;

/// Networks that take new payments. A paused network is still scanned, settled
/// and swept, because customers can pay an address they already have.
pub async fn accepting(db: &impl ConnectionTrait) -> Result<BTreeSet<i32>> {
    Ok(chains::Entity::find()
        .filter(C::Accepting.eq(true))
        .filter(C::Disabled.eq(false))
        .filter(C::StartAtHead.eq(false))
        .select_only()
        .column(C::Chain)
        .into_tuple::<i32>()
        .all(db)
        .await?
        .into_iter()
        .filter(|id| networks::active(*id))
        .collect())
}

/// Change only the settings that are present. `null` restores a default.
pub(super) async fn configure(db: &impl ConnectionTrait, chain: i32, data: &Value) -> Result<u64> {
    let mut row = chains::ActiveModel {
        chain: Set(chain),
        ..Default::default()
    };
    let mut changed = false;
    if let Some(value) = data.get("accepting") {
        let accepting = value.as_bool().context("INVALID_INPUT")?;
        let disabled = data
            .get("disabled")
            .unwrap_or(&Value::Bool(false))
            .as_bool()
            .context("INVALID_INPUT")?;
        ensure!(!(disabled && accepting), "INVALID_INPUT");
        row.accepting = Set(accepting);
        row.disabled = Set(disabled);
        if disabled {
            row.gas_checked = Set(None);
            row.gas_state = Set(None);
            row.gas_snapshot = Set(None);
            nodes::Entity::update_many()
                .filter(N::Chain.eq(chain))
                .filter(N::Requested.eq(true))
                .col_expr(N::Requested, sea_orm::sea_query::Expr::val(false))
                .exec(db)
                .await?;
        }
        changed = true;
    } else {
        ensure!(data.get("disabled").is_none(), "INVALID_INPUT");
    }
    if let Some(value) = data.get("display_name") {
        row.display_name = Set(display_name(value)?);
        changed = true;
    }
    if let Some(value) = data.get("poll_interval_ms") {
        row.poll_interval_ms = Set(poll_interval(value)?);
        changed = true;
    }
    ensure!(changed, "INVALID_INPUT");
    chains::Entity::update(row)
        .exec_without_returning(db)
        .await?;
    Ok(1)
}

/// Time between two head samples of a network.
pub(super) fn interval(app: &App, chain: i32) -> Duration {
    match app
        .networks
        .get(chain)
        .map(|net| net.runtime.poll_ms.load(Ordering::Relaxed))
    {
        Ok(ms) if ms > 0 => Duration::from_millis(ms),
        _ => scanner::default_interval(app.networks.live),
    }
}

/// Every process keeps its own copy, so a change reaches all roles without a
/// restart. A failed read leaves the last known settings in place.
pub async fn worker(app: App) {
    loop {
        if let Err(e) = refresh(&app).await {
            tracing::warn!(%e, "Network settings not refreshed");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

pub(crate) async fn refresh(app: &App) -> Result<()> {
    // An admin save and the periodic refresh can run concurrently. Apply
    // snapshots in read order so a stale refresh cannot restart a stopped chain.
    static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = REFRESH.lock().await;
    let settings = chains::Entity::find().all(&app.db).await?;
    let rows = nodes::Entity::find()
        .filter(N::Role.is_in(["live", "fallback"]))
        .filter(N::Enabled.eq(true))
        .filter(N::Removed.eq(false))
        .all(&app.db)
        .await?;
    for net in app.networks.iter() {
        let row = settings
            .iter()
            .find(|row| row.chain == net.id)
            .context("INVALID_CHAIN")?;
        net.runtime.disabled.send_if_modified(|old| {
            let changed = *old != row.disabled;
            *old = row.disabled;
            changed
        });
        let poll = row
            .poll_interval_ms
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or(0);
        net.runtime.poll_ms.store(poll, Ordering::Relaxed);
        if !net.public_rpc {
            continue;
        }
        let current = net.runtime.nodes();
        let mut next = Vec::new();
        for row in rows.iter().filter(|row| row.chain == net.id) {
            let fingerprint = fingerprint(row);
            // Keep the health history of an unchanged endpoint.
            let known = current.iter().find(|node| {
                node.managed
                    .as_ref()
                    .is_some_and(|managed| managed.fingerprint == fingerprint)
            });
            if let Some(node) = known {
                next.push(node.clone());
                continue;
            }
            match pool::live_client(app, row) {
                Ok((client, url)) => next.push(Endpoint::managed(
                    url,
                    Managed {
                        client,
                        weight: u64::try_from(row.weight).unwrap_or(1),
                        pinned: row.pinned,
                        fallback: row.role == "fallback",
                        fingerprint,
                    },
                )),
                // The error can quote the address, which may hold a key.
                Err(_) => tracing::warn!(chain = net.id, node = row.id, "Endpoint not usable"),
            }
        }
        let same = current.len() == next.len()
            && current.iter().zip(&next).all(|(a, b)| Arc::ptr_eq(a, b));
        if !same {
            tracing::info!(
                chain = net.id,
                endpoints = next.len(),
                "Dashboard endpoints updated"
            );
            *net.runtime
                .nodes
                .write()
                .unwrap_or_else(PoisonError::into_inner) = next;
        }
    }
    Ok(())
}

fn fingerprint(row: &nodes::Model) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        row.id,
        &row.url,
        &row.secret_url,
        &row.credential,
        &row.role,
        row.weight,
        row.pinned,
    )
        .hash(&mut hasher);
    hasher.finish()
}

fn display_name(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let name = value.as_str().context("INVALID_INPUT")?.trim();
    ensure!(
        name.chars().count() <= NAME_LENGTH && !name.chars().any(char::is_control),
        "INVALID_INPUT"
    );
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

fn poll_interval(value: &Value) -> Result<Option<i32>> {
    if value.is_null() {
        return Ok(None);
    }
    let ms = value.as_i64().context("INVALID_INPUT")?;
    ensure!(POLL_RANGE.contains(&ms), "INVALID_INPUT");
    Ok(Some(ms as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_are_bounded_and_null_restores_the_default() {
        assert_eq!(display_name(&json!(null)).unwrap(), None);
        assert_eq!(display_name(&json!("  ")).unwrap(), None);
        assert_eq!(
            display_name(&json!(" Main ")).unwrap().as_deref(),
            Some("Main")
        );
        assert!(display_name(&json!("a\nb")).is_err());
        assert!(display_name(&json!("x".repeat(NAME_LENGTH + 1))).is_err());
        assert!(display_name(&json!(1)).is_err());
        assert_eq!(poll_interval(&json!(null)).unwrap(), None);
        assert_eq!(poll_interval(&json!(900)).unwrap(), Some(900));
        for invalid in [json!(899), json!(60_001), json!(1.5), json!("2000")] {
            assert!(poll_interval(&invalid).is_err());
        }
    }
}
