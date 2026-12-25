pub mod discovery;
mod transport;

use crate::{
    App, field, networks,
    storage::entity::{
        audit, confirmation_policies as policies, cursor_state, rpc_blocked_hosts,
        rpc_metrics as metrics, rpc_networks as chains, rpc_nodes as nodes,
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
pub(crate) use transport::{Subscription, local_read};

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
fn address_label(url: &str) -> String {
    format!("address:{url}")
}
pub(super) fn address(app: &App, node: &nodes::Model) -> Result<url::Url> {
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
pub(super) fn credential(app: &App, node: &nodes::Model) -> Result<Option<String>> {
    node.credential
        .clone()
        .map(|data| open(&app.rpc_key, &node.url, data))
        .transpose()
}
/// Address and client of an endpoint that takes part in payment reads.
pub(super) fn live_client(app: &App, node: &nodes::Model) -> Result<(reqwest::Client, url::Url)> {
    let url = address(app, node)?;
    ensure!(url.scheme() == "https", "RPC_HTTPS_REQUIRED");
    Ok((transport::live(credential(app, node)?.as_deref())?, url))
}

fn candidate(id: i32, url: &str, source: &str) -> Result<nodes::ActiveModel> {
    let endpoint = transport::normalize(url)?;
    Ok(new_node(
        id,
        endpoint_key(&endpoint).to_owned(),
        endpoint.domain().context("INVALID_RPC_URL")?,
        source,
    ))
}

fn new_node(id: i32, url: String, provider: &str, source: &str) -> nodes::ActiveModel {
    nodes::ActiveModel {
        chain: Set(id),
        url: Set(url),
        provider: Set(provider.into()),
        source: Set(source.into()),
        enabled: Set(true),
        weight: Set(1),
        pinned: Set(false),
        removed: Set(false),
        requested: Set(false),
        revision: Set(0),
        purpose: Set("read".into()),
        role: Set("monitor".into()),
        role_override: Set(false),
        health: Set("unknown".into()),
        failures: Set(0),
        capabilities: Set(json!([])),
        ..Default::default()
    }
}

/// Deployment URLs can contain credentials. Persist only a stable reference
/// and always resolve it against the current deployment before use.
fn operator_id(url: &url::Url) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, endpoint_key(url).as_bytes());
    format!(
        "operator:{}",
        alloy::primitives::hex::encode(digest.as_ref())
    )
}

pub(crate) async fn register(
    db: &impl ConnectionTrait,
    networks: &networks::Networks,
) -> Result<()> {
    // Compare locally so private URLs never become SQL parameters.
    let mut known = std::collections::BTreeSet::new();
    for (chain, url) in nodes::Entity::find()
        .select_only()
        .columns([N::Chain, N::Url])
        .filter(N::Removed.eq(false))
        .into_tuple::<(i32, String)>()
        .all(db)
        .await?
    {
        known.insert((chain, url));
    }
    let mut missing = vec![];
    for net in networks.iter() {
        for url in net.deployed() {
            let mut keys = vec![endpoint_key(url).to_owned(), operator_id(url)];
            if let Ok((_, shown)) = transport::conceal(url.as_str()) {
                keys.push(endpoint_key(&shown).to_owned());
            }
            if !keys.into_iter().any(|key| known.contains(&(net.id, key))) {
                missing.push(new_node(
                    net.id,
                    operator_id(url),
                    url.host_str().unwrap_or_default(),
                    "operator",
                ));
            }
        }
    }
    insert(db, missing).await?;
    Ok(())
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
    let mut settled = BTreeMap::new();
    for cursor in cursor_state::Entity::find().all(&app.db).await? {
        settled.insert(cursor.chain, cursor.height);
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
        if !net.runtime.running() {
            continue;
        }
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
            "stale":stale,"settled":settled.get(&net.id),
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
pub(crate) fn endpoint_key(url: &url::Url) -> &str {
    url.as_str().trim_end_matches('/')
}

fn automatic_role(net: &networks::Chain, url: &url::Url) -> &'static str {
    if net.configured(url) {
        return if url.scheme().starts_with("ws") {
            "fallback"
        } else {
            "live"
        };
    }
    if net
        .reserves
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|n| endpoint_key(&n.url) == endpoint_key(url))
    {
        return "fallback";
    }
    "monitor"
}

// Existing deployments store enabled WebSocket subscriptions as "fallback".
// Keep that representation on disk and accept it from older dashboard clients.
fn stored_role<'a>(net: &networks::Chain, url: &url::Url, role: &'a str) -> Result<&'a str> {
    let ws = url.scheme().starts_with("ws");
    match role {
        "monitor" => Ok(role),
        "subscribe" if ws => Ok("fallback"),
        "subscribe" => bail!("RPC_WSS_REQUIRED"),
        "fallback" if !ws || net.configured(url) => Ok(role),
        "live" if !ws => Ok(role),
        "live" | "fallback" => bail!("RPC_HTTPS_REQUIRED"),
        _ => bail!("INVALID_INPUT"),
    }
}

// Keep the deployment summary for existing API clients. The node list itself
// already contains the effective roles, including any operator overrides.
fn imported(net: &networks::Chain) -> Vec<Value> {
    let routing = net.runtime.routing();
    let reserves = net.reserves.read().unwrap_or_else(PoisonError::into_inner);
    let active = net
        .http
        .iter()
        .filter_map(|n| match routing.choice(&n.url) {
            Some(networks::Route::Off) => None,
            Some(networks::Route::Fallback) => Some(("reserve", &n.url)),
            _ => Some(("imported", &n.url)),
        });
    let spare = reserves
        .iter()
        .filter(|n| routing.choice(&n.url).is_none())
        .map(|n| ("reserve", &n.url));
    let ws = net
        .ws
        .iter()
        .filter(|url| routing.choice(url) != Some(networks::Route::Off))
        .map(|url| ("websocket", url));
    active
        .chain(spare)
        .chain(ws)
        .map(|(kind, url)| json!({"kind":kind, "host":url.host_str()}))
        .collect()
}

fn describe(net: &networks::Chain, entry: &nodes::Model, url: &url::Url) -> Value {
    let mut value = json!(entry);
    let deployed = net.configured(url);
    let automatic = !entry.role_override && (entry.enabled || deployed);
    let role = if automatic {
        automatic_role(net, url)
    } else {
        &entry.role
    };
    value["role"] = if role == "fallback" && url.scheme().starts_with("ws") {
        json!("subscribe")
    } else {
        json!(role)
    };
    value["enabled"] = json!(entry.enabled || (automatic && deployed));
    value["deployed"] = json!(deployed);
    value["automatic"] = json!(automatic && role != "monitor");
    value["keyed"] = json!(entry.credential.is_some());
    value["hidden_key"] = json!(entry.secret_url.is_some() || entry.source == "operator");
    value["protocol"] = json!(url.scheme().to_ascii_uppercase());
    if entry.source == "operator" {
        value["url"] = json!(format!("{}://{}", url.scheme(), entry.provider));
    }
    if role != "monitor" && value["enabled"] == true && (deployed || automatic) {
        let reserves = net.reserves.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(node) = net
            .http
            .iter()
            .chain(reserves.iter())
            .find(|n| endpoint_key(&n.url) == endpoint_key(url))
        {
            let status = node.health.snapshot();
            if status["health"] != "untested" || entry.checked.is_none() {
                for key in ["health", "latency", "height"] {
                    value[key] = status[key].clone();
                }
                value["error"] = Value::Null;
            }
        }
    }
    value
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
        let Ok(net) = app.networks.get(entry.chain) else {
            continue;
        };
        if entry.health == "healthy"
            && entry
                .checked
                .is_some_and(|t| t < Utc::now() - chrono::Duration::minutes(3))
        {
            entry.health = "stale".into();
        }
        match address(app, &entry) {
            Ok(url) => nodes.push(describe(net, &entry, &url)),
            Err(_) if entry.source == "operator" => continue,
            Err(_) => {
                let mut value = json!(entry);
                value["hidden_key"] = json!(true);
                value["keyed"] = json!(entry.credential.is_some());
                nodes.push(value);
            }
        }
    }
    nodes.sort_by_key(|node| match node["role"].as_str() {
        Some("live") => 0,
        Some("fallback") => 1,
        Some("subscribe") => 2,
        _ => 3,
    });
    let networks = network_list(app).await?;
    let blocked = blocked_hosts(&app.db).await?;
    Ok(
        json!({"nodes":nodes,"networks":networks,"blocked_hosts":blocked,"local":status(app).await?}),
    )
}
async fn network_list(app: &App) -> Result<Vec<Value>> {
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
        let net = app.networks.get(chain.chain)?;
        networks.push(json!({
            "chain": chain.chain,
            "monitoring": chain.monitoring,
            "discovered_at": chain.discovered_at,
            "mode": policy.mode,
            "depth": policy.depth,
            "default_confirmation_mode": network.default_confirmation_mode,
            "default_confirmations": network.default_confirmations,
            "accepting": chain.accepting,
            "disabled": chain.disabled,
            "starting": !chain.disabled && chain.start_at_head,
            "display_name": chain.display_name,
            "poll_interval_ms": chain.poll_interval_ms,
            "default_poll_interval_ms":
                super::scanner::default_interval(app.networks.live).as_millis() as u64,
            "live_roles": supports_roles(app, net),
            "imported": imported(net),
        }));
    }
    Ok(networks)
}

/// Networks with a private provider use its answers without a second opinion,
/// so an endpoint from the dashboard can only be monitored there.
fn supports_roles(app: &App, net: &networks::Chain) -> bool {
    net.public_rpc && app.deployment.is_some()
}

async fn blocked_hosts(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    Ok(rpc_blocked_hosts::Entity::find()
        .order_by_asc(rpc_blocked_hosts::Column::Host)
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.host)
        .collect())
}

fn host_patterns(value: &Value) -> Result<std::collections::BTreeSet<String>> {
    let entries = value.as_array().context("INVALID_INPUT")?;
    ensure!(entries.len() <= 200, "INVALID_INPUT");
    entries
        .iter()
        .map(|entry| {
            let host = entry
                .as_str()
                .context("INVALID_INPUT")?
                .trim()
                .to_ascii_lowercase();
            ensure!(
                (3..=253).contains(&host.len())
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b)),
                "INVALID_HOST_PATTERN"
            );
            Ok(host)
        })
        .collect()
}

async fn set_blocked_hosts(db: &impl ConnectionTrait, d: &Value) -> Result<u64> {
    let hosts = host_patterns(&d["hosts"])?;
    rpc_blocked_hosts::Entity::delete_many().exec(db).await?;
    let count = hosts.len() as u64;
    if count > 0 {
        let rows = hosts
            .into_iter()
            .map(|host| rpc_blocked_hosts::ActiveModel { host: Set(host) });
        rpc_blocked_hosts::Entity::insert_many(rows)
            .on_conflict(OnConflict::new().do_nothing().to_owned())
            .exec_without_returning(db)
            .await?;
    }
    Ok(count)
}

/// Check every enabled endpoint of every served network soon.
async fn test_all(app: &App, db: &impl ConnectionTrait) -> Result<u64> {
    Ok(nodes::Entity::update_many()
        .filter(
            N::Chain.is_in(
                app.networks
                    .iter()
                    .filter(|net| net.runtime.running())
                    .map(|net| net.id),
            ),
        )
        .filter(N::Removed.eq(false))
        .filter(N::Enabled.eq(true))
        .col_expr(N::Requested, Expr::val(true))
        .col_expr(N::Revision, Expr::col(N::Revision).add(1))
        .col_expr(N::RetryAt, Expr::val(Option::<chrono::DateTime<Utc>>::None))
        .exec(db)
        .await?
        .rows_affected)
}

fn text<'a>(d: &'a Value, name: &str) -> Option<&'a str> {
    d[name].as_str().filter(|value| !value.is_empty())
}
fn key_changed(d: &Value) -> bool {
    text(d, "key").is_some() || d["clear_key"] == true
}

/// The stored credential an endpoint was tested with. A concurrent change of
/// it makes the test void.
struct Admitted(Option<Vec<u8>>);

/// Test an endpoint before using it for payments or subscriptions. This talks to the
/// network, so it runs before the transaction that stores the result.
async fn admission(app: &App, id: i32, d: &Value) -> Result<Option<Admitted>> {
    let role = text(d, "role");
    let stored = match d["id"].as_i64() {
        Some(node) => {
            nodes::Entity::find_by_id(i32::try_from(node).context("NOT_FOUND")?)
                .filter(N::Chain.eq(id))
                .filter(N::Removed.eq(false))
                .one(&app.db)
                .await?
        }
        None => None,
    };
    let current = stored.as_ref().map_or("monitor", |node| node.role.as_str());
    if role.unwrap_or(current) == "monitor" {
        return Ok(None);
    }
    let url = match &stored {
        Some(node) => address(app, node)?,
        None => {
            let mut lines = field(d, "urls")?.lines().map(str::trim);
            let raw = lines
                .find(|line| !line.is_empty())
                .context("INVALID_RPC_URL")?;
            ensure!(lines.all(str::is_empty), "SINGLE_ENDPOINT_REQUIRED");
            transport::parse(raw)?
        }
    };
    let net = app.networks.get(id)?;
    let target = match role {
        Some(role) => stored_role(net, &url, role)?,
        None => current,
    };
    if current != "monitor" && !(current == "fallback" && target == "live") && !key_changed(d) {
        return Ok(None);
    }
    if stored.as_ref().is_some_and(|node| !node.role_override)
        && net.configured(&url)
        && target == "fallback"
    {
        return Ok(None);
    }
    let sealed = stored.as_ref().and_then(|node| node.credential.clone());
    let key = match (text(d, "key"), &stored) {
        (Some(key), _) => Some(key.to_owned()),
        (None, Some(node)) if d["clear_key"] != true => credential(app, node)?,
        _ => None,
    };
    admit(app, id, url, key).await?;
    Ok(Some(Admitted(sealed)))
}

/// An endpoint that was switched off may have changed since its last test.
async fn readmit(app: &App, id: i32, d: &Value) -> Result<()> {
    let ids: Vec<i32> = serde_json::from_value(d["ids"].clone()).context("INVALID_INPUT")?;
    let rows = nodes::Entity::find()
        .filter(N::Chain.eq(id))
        .filter(N::Id.is_in(ids))
        .filter(N::Removed.eq(false))
        .filter(N::Enabled.eq(false))
        .filter(N::Role.ne("monitor"))
        .all(&app.db)
        .await?;
    let tests = rows.iter().map(|node| async move {
        admit(app, id, address(app, node)?, credential(app, node)?).await
    });
    futures_util::future::try_join_all(tests).await?;
    Ok(())
}

async fn admit(app: &App, id: i32, url: url::Url, key: Option<String>) -> Result<()> {
    let net = app.networks.get(id)?;
    let client = if net.configured(&url) {
        if app.deployment.is_none() || url.scheme().starts_with("ws") {
            return Ok(());
        }
        app.http.clone()
    } else {
        ensure!(supports_roles(app, net), "RPC_ROLE_UNSUPPORTED");
        if url.scheme() == "wss" {
            return Subscription::Public { url, key }.check(net.evm_id).await;
        }
        ensure!(url.scheme() == "https", "RPC_HTTPS_REQUIRED");
        networks::provider_group(&url)?;
        transport::live(key.as_deref())
            .ok()
            .context("INVALID_INPUT")?
    };
    let node = networks::Endpoint::managed(
        url.clone(),
        networks::Managed {
            client: client.clone(),
            weight: 1,
            pinned: false,
            fallback: false,
            fingerprint: 0,
        },
    );
    let checks = async {
        super::rpc::follows_chain(app, net, node).await?;
        // The cause can quote the address, so only the code is returned.
        crate::contracts::reserves::admit(app, id, url, client)
            .await
            .ok()
            .context("RPC_ADMISSION_FAILED")
    };
    tokio::time::timeout(Duration::from_secs(25), checks)
        .await
        .ok()
        .context("RPC_UNREACHABLE")??;
    Ok(())
}

async fn save(
    app: &App,
    tx: &sea_orm::DatabaseTransaction,
    id: i32,
    d: &Value,
    admitted: Option<Admitted>,
) -> Result<u64> {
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
        lines.len() == 1
            || (d["key"].as_str().is_none_or(str::is_empty) && Value::is_null(&d["id"])),
        "SINGLE_ENDPOINT_REQUIRED"
    );
    let role = text(d, "role");
    let blocked = if Value::is_null(&d["id"]) {
        blocked_hosts(tx).await?
    } else {
        Vec::new()
    };
    let edited = match d["id"].as_i64() {
        Some(node) => {
            nodes::Entity::find_by_id(i32::try_from(node).context("NOT_FOUND")?)
                .filter(N::Chain.eq(id))
                .one(tx)
                .await?
        }
        None => None,
    };
    let single = lines.len() == 1;
    let net = app.networks.get(id)?;
    if let Some(node) = &edited {
        ensure!(!net.configured(&address(app, node)?), "CONFLICT");
    }
    let mut added = 0;
    for raw in lines {
        // An edit sends the address back as it was shown.
        let unchanged = edited
            .as_ref()
            .is_some_and(|node| node.url == raw.trim_end_matches('/'));
        let (full, shown) = if unchanged {
            let url = transport::normalize(raw)?;
            (url.clone(), url)
        } else {
            transport::conceal(raw)?
        };
        if !unchanged && net.configured(&full) {
            ensure!(!single, "CONFLICT");
            continue;
        }
        let role = role.map(|role| stored_role(net, &full, role)).transpose()?;
        let host = full.host_str().unwrap_or_default();
        if blocked.iter().any(|part| host.contains(part)) {
            ensure!(!single, "RPC_HOST_BLOCKED");
            continue;
        }
        let mut node = candidate(id, shown.as_str(), "manual")?;
        let address = node.url.clone().unwrap();
        let sealed_url = (full != shown)
            .then(|| seal(&app.rpc_key, &address_label(&address), full.as_str()))
            .transpose()?;
        node.secret_url = Set(sealed_url.clone());
        node.role_override = Set(true);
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
                Value::is_null(&d["id"]) || (!old.removed && d["id"] == old.id),
                "CONFLICT"
            );
            if !old.removed {
                node.source = Set(old.source.clone());
                node.role_override = Set(old.role_override || role.is_some());
            }
            let current = if old.removed { "monitor" } else { &old.role };
            let role = role.unwrap_or(current);
            if role != "monitor"
                && (current == "monitor"
                    || (current == "fallback" && role == "live")
                    || key_changed(d))
            {
                let tested = admitted.as_ref().context("CONFLICT")?;
                ensure!(tested.0 == old.credential, "CONFLICT");
            }
            node.role = Set(role.into());
            if sealed_url.is_none() {
                node.secret_url = Set(old.secret_url);
            }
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
            if let Some(role) = role.filter(|role| *role != "monitor") {
                ensure!(admitted.is_some(), "CONFLICT");
                node.role = Set(role.into());
            }
            added += insert(tx, vec![node]).await?;
        }
    }
    ensure!(added > 0, "CONFLICT");
    Ok(added)
}
pub async fn admin(app: &App, actor: &str, op: &str, d: &Value) -> Result<Value> {
    match op {
        "rpc-nodes" => return inventory(app).await,
        "rpc-networks" => return Ok(Value::Array(network_list(app).await?)),
        "rpc-test-all" | "rpc-blocklist" => {
            let tx = app.db.begin().await?;
            let (count, detail) = if op == "rpc-blocklist" {
                let count = set_blocked_hosts(&tx, d).await?;
                (count, json!({"hosts":d["hosts"]}))
            } else {
                let count = test_all(app, &tx).await?;
                (count, json!({"count":count}))
            };
            audit::Entity::insert(audit::ActiveModel {
                actor: Set(actor.into()),
                action: Set(op.into()),
                detail: Set(detail),
                ..Default::default()
            })
            .exec(&tx)
            .await?;
            tx.commit().await?;
            return Ok(json!({"count":count}));
        }
        _ => {}
    }
    let id = chain(app, d)?;
    if matches!(
        op,
        "rpc-test"
            | "rpc-lookup"
            | "rpc-discover"
            | "rpc-save"
            | "rpc-import"
            | "rpc-role"
            | "rpc-toggle"
    ) {
        ensure!(app.networks.running(id), "NETWORK_UNAVAILABLE");
    }
    let admitted = match op {
        "rpc-save" | "rpc-import" | "rpc-role" => admission(app, id, d).await?,
        "rpc-toggle" if d["enabled"] == true => {
            readmit(app, id, d).await?;
            None
        }
        _ => None,
    };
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
    let changes_routes = matches!(
        op,
        "rpc-role" | "rpc-toggle" | "rpc-remove" | "rpc-save" | "rpc-import"
    );
    if changes_routes {
        // Serialize edits on this network, including multi-node operations.
        chains::Entity::find_by_id(id)
            .lock_exclusive()
            .one(&tx)
            .await?
            .context("INVALID_CHAIN")?;
    }
    let count = match op {
        "rpc-confirmations" => super::confirmations::configure(&tx, id, d).await?,
        "rpc-network" => super::settings::configure(&tx, id, d).await?,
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
        "rpc-save" | "rpc-import" => save(app, &tx, id, d, admitted).await?,
        "rpc-role" => {
            let role = field(d, "role")?;
            let node =
                i32::try_from(d["id"].as_i64().context("INVALID_INPUT")?).context("NOT_FOUND")?;
            let row = nodes::Entity::find_by_id(node)
                .filter(N::Chain.eq(id))
                .filter(N::Removed.eq(false))
                .lock_exclusive()
                .one(&tx)
                .await?
                .context("NOT_FOUND")?;
            let net = app.networks.get(id)?;
            let url = address(app, &row)?;
            let role = stored_role(net, &url, role)?;
            let downgrade = net.configured(&url) && !row.role_override && role == "fallback";
            if role != "monitor"
                && !downgrade
                && (row.role == "monitor" || (row.role == "fallback" && role == "live"))
            {
                ensure!(
                    admitted.context("CONFLICT")?.0 == row.credential,
                    "CONFLICT"
                );
            }
            nodes::Entity::update(nodes::ActiveModel {
                id: Set(node),
                role: Set(role.to_owned()),
                enabled: Set(row.enabled || (!row.role_override && net.configured(&url))),
                role_override: Set(true),
                retry_at: Set(None),
                revision: Set(row.revision + 1),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            1
        }
        "rpc-test" | "rpc-toggle" | "rpc-remove" => {
            let ids: Vec<i32> =
                serde_json::from_value(d["ids"].clone()).context("INVALID_INPUT")?;
            if op != "rpc-test" {
                let net = app.networks.get(id)?;
                let targets = nodes::Entity::find()
                    .filter(N::Chain.eq(id))
                    .filter(N::Id.is_in(ids.iter().copied()))
                    .filter(N::Removed.eq(false))
                    .all(&tx)
                    .await?;
                for node in targets {
                    let url = address(app, &node)?;
                    if op == "rpc-remove" {
                        ensure!(!net.configured(&url), "CONFLICT");
                    } else if !node.role_override && (net.configured(&url) || d["enabled"] == false)
                    {
                        // Freeze the current automatic role when switching a node off.
                        nodes::Entity::update(nodes::ActiveModel {
                            id: Set(node.id),
                            role: Set(automatic_role(net, &url).to_owned()),
                            role_override: Set(true),
                            ..Default::default()
                        })
                        .exec_without_returning(&tx)
                        .await?;
                    }
                }
            }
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
                    .col_expr(N::Role, Expr::val("monitor"))
                    .col_expr(N::SecretUrl, Expr::val(Option::<Vec<u8>>::None))
                    .col_expr(N::Credential, Expr::val(Option::<Vec<u8>>::None)),
            };
            update.exec(&tx).await?.rows_affected
        }
        _ => bail!("NOT_FOUND"),
    };
    ensure!(count > 0, "NOT_FOUND");
    if changes_routes {
        super::settings::validate_routes(app, &tx, id).await?;
    }
    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.into()),
        action: Set(op.into()),
        detail: Set(match op {
            "rpc-confirmations" => json!({"chain":id,"mode":d["mode"],"depth":d["depth"]}),
            "rpc-network" => json!({"chain":id,"accepting":d["accepting"],"disabled":d["disabled"],
                "display_name":d["display_name"],"poll_interval_ms":d["poll_interval_ms"]}),
            _ => json!({"chain":id,"ids":d["ids"],"id":d["id"],"role":d["role"],"count":count}),
        }),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    if (op == "rpc-network" || changes_routes)
        && let Err(e) = super::settings::refresh(app).await
    {
        tracing::warn!(%e, "Network settings refresh deferred");
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_hosts_are_normalized_and_bounded() {
        let hosts = host_patterns(&json!([" Relay. ", "relay.", "flashbots"])).unwrap();
        assert_eq!(
            hosts.into_iter().collect::<Vec<_>>(),
            ["flashbots", "relay."]
        );
        for invalid in [
            json!(null),
            json!(["a"]),
            json!(["https://x.example"]),
            json!([1]),
        ] {
            assert!(host_patterns(&invalid).is_err());
        }
    }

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
