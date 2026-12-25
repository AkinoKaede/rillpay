pub mod discovery;
mod transport;

use crate::{
    App, field, networks,
    storage::entity::{
        audit, confirmation_policies as policies, cursor_state, rpc_metrics as metrics,
        rpc_networks as chains, rpc_nodes as nodes,
    },
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Timelike, Utc};
use nodes::Column as N;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait,
    sea_query::{Expr, ExprTrait, OnConflict},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
pub use transport::local_read;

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

fn candidate(id: i32, url: &str, source: &str) -> Result<nodes::ActiveModel> {
    let endpoint = transport::normalize(url)?;
    Ok(nodes::ActiveModel {
        chain: Set(id),
        url: Set(endpoint.as_str().trim_end_matches('/').to_string()),
        provider: Set(endpoint.domain().context("INVALID_RPC_URL")?.into()),
        source: Set(source.into()),
        enabled: Set(true),
        weight: Set(1),
        pinned: Set(false),
        removed: Set(false),
        requested: Set(false),
        revision: Set(0),
        purpose: Set("read".into()),
        health: Set("unknown".into()),
        failures: Set(0),
        capabilities: Set(json!([])),
        ..Default::default()
    })
}
async fn insert(db: &impl ConnectionTrait, entries: Vec<nodes::ActiveModel>) -> Result<u64> {
    if entries.is_empty() {
        return Ok(0);
    }
    Ok(nodes::Entity::insert_many(entries)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?)
}
#[derive(serde::Deserialize)]
pub(crate) struct Seed {
    pub chain_id: i32,
    pub endpoints: Vec<String>,
}

pub(crate) fn seeds() -> Result<Vec<Seed>> {
    #[derive(serde::Deserialize)]
    struct Catalog {
        chains: Vec<Seed>,
    }
    let data: Catalog = serde_json::from_str(include_str!("../../../resources/rpc-seeds.json"))?;
    Ok(data.chains)
}

pub async fn seed(db: &impl ConnectionTrait) -> Result<()> {
    let rows = networks::CATALOG.iter().map(|n| chains::ActiveModel {
        chain: Set(n.chain_id),
        monitoring: Set(false),
        warning_runs: Set(20),
        min_balance: Set(0.into()),
        ..Default::default()
    });
    chains::Entity::insert_many(rows)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    let mut entries = vec![];
    for chain in seeds()? {
        for raw in chain.endpoints {
            entries.push(candidate(chain.chain_id, &raw, "seed")?);
        }
    }
    insert(db, entries).await?;
    Ok(())
}

#[derive(Default)]
struct Counts {
    success: i64,
    failure: i64,
    ms: i64,
}
static COUNTS: LazyLock<Mutex<BTreeMap<i32, Counts>>> = LazyLock::new(Default::default);
// The counters stay usable even if another thread panicked while holding them.
fn counts() -> MutexGuard<'static, BTreeMap<i32, Counts>> {
    COUNTS.lock().unwrap_or_else(PoisonError::into_inner)
}
pub fn record(chain: i32, ok: bool, elapsed: Duration) {
    let mut map = counts();
    let count = map.entry(chain).or_default();
    count.success += i64::from(ok);
    count.failure += i64::from(!ok);
    count.ms += elapsed.as_millis() as i64;
}
pub async fn metrics(app: App) {
    use metrics::Column as M;
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let counts = std::mem::take(&mut *counts());
        if counts.is_empty() {
            continue;
        }
        let minute = Utc::now()
            .fixed_offset()
            .with_second(0)
            .and_then(|time| time.with_nanosecond(0))
            .expect("zero is a valid second and nanosecond");
        let rows = counts.into_iter().map(|(chain, c)| metrics::ActiveModel {
            chain: Set(chain),
            minute: Set(minute),
            success: Set(c.success),
            failure: Set(c.failure),
            duration_ms: Set(c.ms),
        });
        let mut conflict = OnConflict::columns([M::Chain, M::Minute]);
        for column in [M::Success, M::Failure, M::DurationMs] {
            conflict.value(
                column,
                Expr::col((metrics::Entity, column)).add(Expr::col(("excluded", column))),
            );
        }
        if metrics::Entity::insert_many(rows)
            .on_conflict(conflict)
            .exec_without_returning(&app.db)
            .await
            .is_err()
        {
            tracing::warn!("RPC metric flush failed");
        }
    }
}
pub async fn status(app: &App) -> Result<Vec<Value>> {
    let mut stats = BTreeMap::<i32, Counts>::new();
    let since = Utc::now() - chrono::Duration::minutes(5);
    for m in metrics::Entity::find()
        .filter(metrics::Column::Minute.gt(since))
        .all(&app.db)
        .await?
    {
        let counts = stats.entry(m.chain).or_default();
        counts.success += m.success;
        counts.failure += m.failure;
        counts.ms += m.duration_ms;
    }
    let mut heights = policies::Entity::find()
        .select_only()
        .columns([policies::Column::Chain, policies::Column::Seen])
        .filter(policies::Column::SeenHash.is_not_null())
        .into_tuple::<(i32, i64)>()
        .all(&app.db)
        .await?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    for cursor in cursor_state::Entity::find().all(&app.db).await? {
        heights
            .entry(cursor.chain)
            .and_modify(|height| *height = std::cmp::max(*height, cursor.height))
            .or_insert(cursor.height);
    }
    let keys = app
        .networks
        .iter()
        .map(|net| format!("chain:head:{}", net.id))
        .collect::<Vec<_>>();
    let heads: Vec<Option<String>> = redis::cmd("MGET")
        .arg(&keys)
        .query_async(&mut app.cache.clone())
        .await
        .unwrap_or_default();
    let mut result = Vec::new();
    for (index, net) in app.networks.iter().enumerate() {
        let counts = stats.remove(&net.id).unwrap_or_default();
        let sample = heads
            .get(index)
            .and_then(Option::as_deref)
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .unwrap_or_default();
        let height = heights.get(&net.id);
        let stale = sample["updated"]
            .as_str()
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|at| at < Utc::now() - chrono::Duration::seconds(20));
        result.push(json!({
            "chain":net.id,"updated":sample["updated"],"head":sample["height"],"height":height,
            "stale":stale,
            "success":counts.success,"failure":counts.failure,
            "latency":counts.ms.checked_div(counts.success+counts.failure)
        }));
    }
    Ok(result)
}
fn chain(app: &App, d: &Value) -> Result<i32> {
    let id = serde_json::from_value(d["chain"].clone()).context("INVALID_CHAIN")?;
    ensure!(app.networks.contains(id), "INVALID_CHAIN");
    Ok(id)
}
async fn inventory(app: &App) -> Result<Value> {
    let mut nodes = vec![];
    for mut entry in nodes::Entity::find()
        .filter(N::Removed.eq(false))
        .order_by_asc(N::Chain)
        .order_by_desc(N::Pinned)
        .order_by_asc(N::Id)
        .all(&app.db)
        .await?
    {
        if !app.networks.contains(entry.chain) {
            continue;
        }
        if entry.health == "healthy"
            && entry
                .checked
                .is_some_and(|t| t < Utc::now() - chrono::Duration::minutes(3))
        {
            entry.health = "stale".into();
        }
        let mut value = json!(entry);
        value["keyed"] = json!(entry.credential.is_some());
        nodes.push(value);
    }
    let mut networks = Vec::new();
    for (policy, chain) in policies::Entity::find()
        .find_also_related(chains::Entity)
        .order_by_asc(policies::Column::Chain)
        .all(&app.db)
        .await?
    {
        let Some(network) =
            networks::catalog_entry(policy.chain).filter(|net| app.networks.contains(net.chain_id))
        else {
            continue;
        };
        let chain = chain.context("INVALID_CHAIN")?;
        networks.push(json!({
            "chain": chain.chain,
            "monitoring": chain.monitoring,
            "discovered_at": chain.discovered_at,
            "mode": policy.mode,
            "depth": policy.depth,
            "default_confirmations": network.default_confirmations,
        }));
    }
    Ok(json!({"nodes":nodes,"networks":networks,"local":status(app).await?}))
}

async fn save(app: &App, tx: &sea_orm::DatabaseTransaction, id: i32, d: &Value) -> Result<u64> {
    let lines = field(d, "urls")?
        .lines()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .collect::<Vec<_>>();
    let purpose = d["purpose"].as_str().unwrap_or("read");
    let weight = d["weight"].as_i64().unwrap_or(1);
    ensure!(
        (1..=100).contains(&lines.len())
            && (1..=100).contains(&weight)
            && matches!(purpose, "read" | "verify" | "both"),
        "INVALID_INPUT"
    );
    ensure!(
        lines.len() == 1 || (d["key"].as_str().is_none_or(str::is_empty) && d.get("id").is_none()),
        "SINGLE_ENDPOINT_REQUIRED"
    );
    let mut added = 0;
    for raw in lines {
        let mut node = candidate(id, raw, "manual")?;
        let address = node.url.clone().unwrap();
        if let Some(p) = d["provider"].as_str().filter(|s| !s.is_empty()) {
            ensure!(p.len() <= 120, "INVALID_INPUT");
            node.provider = Set(p.into());
        }
        node.weight = Set(weight as i32);
        node.purpose = Set(purpose.into());
        node.pinned = Set(d["pinned"] == true);
        let secret = d["key"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|v| seal(&app.rpc_key, &address, v))
            .transpose()?;
        node.credential = Set(secret.clone());
        let previous = nodes::Entity::find()
            .filter(N::Chain.eq(id))
            .filter(N::Url.eq(&address))
            .lock_exclusive()
            .one(tx)
            .await?;
        if let Some(old) = previous {
            if !old.removed && d["id"] != old.id {
                continue;
            }
            ensure!(
                d.get("id").is_none() || (!old.removed && d["id"] == old.id),
                "CONFLICT"
            );
            node.id = Set(old.id);
            node.revision = Set(old.revision + 1);
            node.enabled = Set(old.enabled || old.removed);
            node.retry_at = Set(None);
            node.checked = Set(None);
            node.error = Set(None);
            node.height = Set(None);
            node.latency = Set(None);
            if secret.is_none() && d["clear_key"] != true {
                node.credential = Set(old.credential);
            }
            nodes::Entity::update(node)
                .exec_without_returning(tx)
                .await?;
            added += 1;
        } else {
            ensure!(Value::is_null(&d["id"]), "INVALID_RPC_URL");
            added += insert(tx, vec![node]).await?;
        }
    }
    ensure!(added > 0, "CONFLICT");
    Ok(added)
}
pub async fn admin(app: &App, actor: &str, op: &str, d: &Value) -> Result<Value> {
    if op == "rpc-nodes" {
        return inventory(app).await;
    }
    let id = chain(app, d)?;
    if op == "rpc-lookup" {
        return transport::lookup(app, id, field(d, "hash")?).await;
    }
    if op == "rpc-discover" {
        let summary = discovery::refresh(app, id).await?;
        audit::Entity::insert(audit::ActiveModel {
            actor: Set(actor.into()),
            action: Set(op.into()),
            detail: Set(json!({"chain":id,"count":summary["count"]})),
            ..Default::default()
        })
        .exec(&app.db)
        .await?;
        return Ok(summary);
    }
    let tx = app.db.begin().await?;
    let count = match op {
        "rpc-confirmations" => super::confirmations::configure(&tx, id, d).await?,
        "rpc-monitor" => {
            chains::Entity::update(chains::ActiveModel {
                chain: Set(id),
                monitoring: Set(d["enabled"].as_bool().context("INVALID_INPUT")?),
                discovered_at: Set(None),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            1
        }
        "rpc-threshold" => {
            let warning = d["runs"].as_i64().context("INVALID_INPUT")?;
            ensure!((1..=100000).contains(&warning), "INVALID_INPUT");
            chains::Entity::update(chains::ActiveModel {
                chain: Set(id),
                warning_runs: Set(warning as i32),
                min_balance: Set(crate::rates::decimal(field(d, "minimum")?, true)?.parse()?),
                gas_checked: Set(None),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            1
        }
        "rpc-save" | "rpc-import" => save(app, &tx, id, d).await?,
        "rpc-test" | "rpc-toggle" | "rpc-remove" => {
            let ids: Vec<i32> =
                serde_json::from_value(d["ids"].clone()).context("INVALID_INPUT")?;
            let mut update = nodes::Entity::update_many()
                .filter(N::Chain.eq(id))
                .filter(N::Id.is_in(ids))
                .filter(N::Removed.eq(false))
                .col_expr(N::Requested, Expr::val(op == "rpc-test"))
                .col_expr(N::Revision, Expr::col(N::Revision).add(1))
                .col_expr(N::RetryAt, Expr::val(Option::<chrono::DateTime<Utc>>::None))
                .col_expr(N::Health, Expr::val("unknown"));
            update = match op {
                "rpc-test" => update.filter(N::Enabled.eq(true)),
                "rpc-toggle" => update.col_expr(
                    N::Enabled,
                    Expr::val(d["enabled"].as_bool().context("INVALID_INPUT")?),
                ),
                _ => update
                    .col_expr(N::Removed, Expr::val(true))
                    .col_expr(N::Credential, Expr::val(Option::<Vec<u8>>::None)),
            };
            update.exec(&tx).await?.rows_affected
        }
        _ => bail!("NOT_FOUND"),
    };
    ensure!(count > 0, "NOT_FOUND");
    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.into()),
        action: Set(op.into()),
        detail: Set(if op == "rpc-confirmations" {
            json!({"chain":id,"mode":d["mode"],"depth":d["depth"]})
        } else {
            json!({"chain":id,"ids":d["ids"],"id":d["id"],"count":count})
        }),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(json!({"count":count}))
}
pub async fn worker(app: App) {
    let mut round = 0u64;
    loop {
        if let Err(e) = transport::check_due(&app).await {
            tracing::warn!(%e,"RPC checks delayed");
        }
        if round.is_multiple_of(30) {
            let _ = metrics::Entity::delete_many()
                .filter(metrics::Column::Minute.lt(Utc::now() - chrono::Duration::days(1)))
                .exec(&app.db)
                .await;
        }
        round += 1;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
