use super::transport;
use crate::{
    App, networks,
    storage::entity::{rpc_blocked_hosts, rpc_networks as chains, rpc_nodes as nodes},
};
use anyhow::{Context, Result, bail, ensure};
use nodes::Column as N;
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    sea_query::OnConflict,
};
use serde_json::{Value, json};
use std::sync::PoisonError;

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

pub(crate) fn endpoint_key(url: &url::Url) -> &str {
    url.as_str().trim_end_matches('/')
}

/// Deployment URLs can contain credentials. Persist only a stable reference
/// and always resolve it against the current deployment before use.
pub(super) fn operator_id(url: &url::Url) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, endpoint_key(url).as_bytes());
    format!(
        "operator:{}",
        alloy::primitives::hex::encode(digest.as_ref())
    )
}

pub(crate) fn candidate(id: i32, url: &str, source: &str) -> Result<nodes::ActiveModel> {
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

pub(crate) async fn insert(
    db: &impl ConnectionTrait,
    entries: Vec<nodes::ActiveModel>,
) -> Result<u64> {
    if entries.is_empty() {
        return Ok(0);
    }
    Ok(nodes::Entity::insert_many(entries)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?)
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
    let mut initial = vec![];
    for chain in seeds()? {
        for url in chain.endpoints {
            if let Ok(entry) = candidate(chain.chain_id, &url, "seed") {
                initial.push(entry);
            }
        }
    }
    insert(db, initial).await?;
    Ok(())
}

pub(crate) fn automatic_role(net: &networks::Chain, url: &url::Url) -> &'static str {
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
pub(crate) fn stored_role<'a>(
    net: &networks::Chain,
    url: &url::Url,
    role: &'a str,
) -> Result<&'a str> {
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
pub(crate) fn imported(net: &networks::Chain) -> Vec<Value> {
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

pub(crate) fn describe(net: &networks::Chain, entry: &nodes::Model, url: &url::Url) -> Value {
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

/// Networks with a private provider use its answers without a second opinion,
/// so an endpoint from the dashboard can only be monitored there.
pub(crate) fn supports_roles(app: &App, net: &networks::Chain) -> bool {
    net.public_rpc && app.deployment.is_some()
}

pub(crate) async fn blocked_hosts(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    Ok(rpc_blocked_hosts::Entity::find()
        .order_by_asc(rpc_blocked_hosts::Column::Host)
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.host)
        .collect())
}

pub(crate) fn host_patterns(value: &Value) -> Result<std::collections::BTreeSet<String>> {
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

pub(crate) async fn set_blocked_hosts(db: &impl ConnectionTrait, d: &Value) -> Result<u64> {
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
}
