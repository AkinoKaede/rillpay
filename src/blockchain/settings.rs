//! Per-network settings an owner can change while the gateway runs.
use super::{
    networks::{Managed, Route, Routing},
    pool, scanner,
};
use crate::{
    App,
    networks::{self, Endpoint},
    storage::entity::{rpc_networks as chains, rpc_nodes as nodes},
};
use anyhow::{Context, Result, ensure};
use chains::Column as C;
use nodes::Column as N;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{PoisonError, atomic::Ordering},
    time::Duration,
};

/// Allowed time between two head samples, in milliseconds.
const POLL_RANGE: std::ops::RangeInclusive<i64> = 900..=60_000;
const NAME_LENGTH: usize = 40;

/// Networks that take new payments. A paused network is still scanned, settled
/// and swept, because customers can pay an address they already have.
pub async fn accepting(
    db: &impl ConnectionTrait,
    networks: Option<&networks::Networks>,
) -> Result<BTreeSet<i32>> {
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
        .filter(|id| {
            networks.map_or_else(
                || networks::catalog_entry(*id).is_some(),
                |active| active.contains(*id),
            )
        })
        .collect())
}

/// Change only the settings that are present. `null` restores a default.
pub(crate) async fn configure(db: &impl ConnectionTrait, chain: i32, data: &Value) -> Result<u64> {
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
pub async fn worker(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Err(e) = refresh(&app).await {
            tracing::warn!(%e, "Network settings not refreshed");
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(3), &mut stop).await {
            break;
        }
    }
}

pub(crate) async fn refresh(app: &App) -> Result<()> {
    // An admin save and the periodic refresh can run concurrently. Apply
    // snapshots in read order so a stale refresh cannot restart a stopped chain.
    let _guard = app.settings_refresh.lock().await;
    let settings = chains::Entity::find().all(&app.db).await?;
    let rows = routing_rows().order_by_asc(N::Id).all(&app.db).await?;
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
        let (next, subscriptions) = routing(app, net, &rows);
        *net.runtime
            .routing
            .write()
            .unwrap_or_else(PoisonError::into_inner) = next;
        net.runtime.subscriptions.send_if_modified(|old| {
            if *old == subscriptions {
                return false;
            }
            *old = subscriptions;
            true
        });
    }
    Ok(())
}

fn routing_rows() -> sea_orm::Select<nodes::Entity> {
    nodes::Entity::find().filter(
        Condition::any()
            .add(N::RoleOverride.eq(true))
            .add(N::Enabled.eq(false))
            .add(N::Removed.eq(true)),
    )
}

fn routing(
    app: &App,
    net: &networks::Chain,
    rows: &[nodes::Model],
) -> (Routing, Vec<pool::Subscription>) {
    let mut next = Routing::default();
    let mut subscriptions = Vec::new();
    let current = net.runtime.routing();
    for row in rows.iter().filter(|row| row.chain == net.id) {
        let Ok(url) = pool::address(app, row) else {
            continue;
        };
        let deployed = net.configured(&url);
        // Before role overrides existed the switch on a matching seed only
        // controlled its probe. Keep those deployments operational on upgrade.
        if deployed && !row.role_override {
            continue;
        }
        let route = match row.role.as_str() {
            _ if row.removed || !row.enabled => Route::Off,
            "live" => Route::Primary,
            "fallback" => Route::Fallback,
            _ => Route::Off,
        };
        next.choices
            .insert(pool::endpoint_key(&url).to_owned(), route);
        if deployed || !net.public_rpc || route == Route::Off {
            continue;
        }
        if url.scheme() == "wss" {
            if route == Route::Fallback
                && let Ok(key) = pool::credential(app, row)
            {
                subscriptions.push(pool::Subscription::Public { url, key });
            }
            continue;
        }
        let fingerprint = fingerprint(row);
        if let Some(node) = current.nodes.iter().find(|node| {
            node.managed
                .as_ref()
                .is_some_and(|m| m.fingerprint == fingerprint)
        }) {
            next.nodes.push(node.clone());
            continue;
        }
        match pool::live_client(app, row) {
            Ok((client, url)) => next.nodes.push(Endpoint::managed(
                url,
                Managed {
                    client,
                    weight: u64::try_from(row.weight).unwrap_or(1),
                    pinned: row.pinned,
                    fallback: route == Route::Fallback,
                    fingerprint,
                },
            )),
            Err(_) => tracing::warn!(chain = net.id, node = row.id, "Endpoint not usable"),
        }
    }
    if let Some(url) = &net.ws
        && next.choice(url) != Some(Route::Off)
    {
        subscriptions.push(pool::Subscription::Imported(url.clone()));
    }
    (next, subscriptions)
}

/// Check the proposed configuration in the same transaction as the change.
/// Temporary automatic reserves can rotate out and cannot guarantee a quorum.
pub(crate) async fn validate_routes(app: &App, db: &impl ConnectionTrait, id: i32) -> Result<()> {
    let net = app.networks.get(id)?;
    let rows = routing_rows().filter(N::Chain.eq(id)).all(db).await?;
    let (routes, _) = routing(app, net, &rows);
    let senders: Vec<_> = net
        .http
        .iter()
        .filter(|n| routes.choice(&n.url) != Some(Route::Off))
        .collect();
    ensure!(
        senders
            .iter()
            .any(|n| routes.choice(&n.url) != Some(Route::Fallback)),
        "RPC_SENDER_REQUIRED"
    );
    let votes = if net.public_rpc {
        senders
            .into_iter()
            .chain(&routes.nodes)
            .filter_map(|n| networks::provider_group(&n.url).ok())
            .collect::<BTreeSet<_>>()
            .len()
    } else {
        senders.len()
    };
    ensure!(votes >= net.http.len().min(2), "RPC_QUORUM_REQUIRED");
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
