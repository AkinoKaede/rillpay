use crate::{
    App,
    blockchain::{
        confirmations,
        pool::{self, Subscription, discovery},
        rpc, scanner, settings,
    },
    field, networks,
    storage::entity::{
        audit, confirmation_policies as policies, rpc_networks as chains, rpc_nodes as nodes,
    },
};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use nodes::Column as N;
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use serde_json::{Value, json};
use std::time::Duration;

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
        match pool::address(app, &entry) {
            Ok(url) => nodes.push(pool::describe(net, &entry, &url)),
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
    let blocked = pool::blocked_hosts(&app.db).await?;
    Ok(
        json!({"nodes":nodes,"networks":networks,"blocked_hosts":blocked,"local":pool::status(app).await?}),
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
                scanner::default_interval(app.networks.live).as_millis() as u64,
            "live_roles": pool::supports_roles(app, net),
            "imported": pool::imported(net),
        }));
    }
    Ok(networks)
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
        Some(node) => pool::address(app, node)?,
        None => {
            let mut lines = field(d, "urls")?.lines().map(str::trim);
            let raw = lines
                .find(|line| !line.is_empty())
                .context("INVALID_RPC_URL")?;
            ensure!(lines.all(str::is_empty), "SINGLE_ENDPOINT_REQUIRED");
            pool::parse_url(raw)?
        }
    };
    let net = app.networks.get(id)?;
    let target = match role {
        Some(role) => pool::stored_role(net, &url, role)?,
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
        (None, Some(node)) if d["clear_key"] != true => pool::credential(app, node)?,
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
        admit(
            app,
            id,
            pool::address(app, node)?,
            pool::credential(app, node)?,
        )
        .await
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
        ensure!(pool::supports_roles(app, net), "RPC_ROLE_UNSUPPORTED");
        if url.scheme() == "wss" {
            return Subscription::Public { url, key }.check(net.evm_id).await;
        }
        ensure!(url.scheme() == "https", "RPC_HTTPS_REQUIRED");
        networks::provider_group(&url)?;
        pool::live_http_client(key.as_deref())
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
        rpc::follows_chain(app, net, node).await?;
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
        pool::blocked_hosts(tx).await?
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
        ensure!(!net.configured(&pool::address(app, node)?), "CONFLICT");
    }
    let mut added = 0;
    for raw in lines {
        // An edit sends the address back as it was shown.
        let unchanged = edited
            .as_ref()
            .is_some_and(|node| node.url == raw.trim_end_matches('/'));
        let (full, shown) = if unchanged {
            let url = pool::normalize_url(raw)?;
            (url.clone(), url)
        } else {
            pool::conceal_url(raw)?
        };
        if !unchanged && net.configured(&full) {
            ensure!(!single, "CONFLICT");
            continue;
        }
        let role = role
            .map(|role| pool::stored_role(net, &full, role))
            .transpose()?;
        let host = full.host_str().unwrap_or_default();
        if blocked.iter().any(|part| host.contains(part)) {
            ensure!(!single, "RPC_HOST_BLOCKED");
            continue;
        }
        let mut node = pool::candidate(id, shown.as_str(), "manual")?;
        let address = node.url.clone().unwrap();
        let sealed_url = (full != shown)
            .then(|| pool::seal(&app.rpc_key, &pool::address_label(&address), full.as_str()))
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
            .map(|v| pool::seal(&app.rpc_key, &address, v))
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
            added += pool::insert(tx, vec![node]).await?;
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
                let count = pool::set_blocked_hosts(&tx, d).await?;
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
        return pool::lookup_tx(app, id, field(d, "hash")?).await;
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
        "rpc-confirmations" => confirmations::configure(&tx, id, d).await?,
        "rpc-network" => settings::configure(&tx, id, d).await?,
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
            let url = pool::address(app, &row)?;
            let role = pool::stored_role(net, &url, role)?;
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
                    let url = pool::address(app, &node)?;
                    if op == "rpc-remove" {
                        ensure!(!net.configured(&url), "CONFLICT");
                    } else if !node.role_override && (net.configured(&url) || d["enabled"] == false)
                    {
                        // Freeze the current automatic role when switching a node off.
                        nodes::Entity::update(nodes::ActiveModel {
                            id: Set(node.id),
                            role: Set(pool::automatic_role(net, &url).to_owned()),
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
        settings::validate_routes(app, &tx, id).await?;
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
        && let Err(e) = settings::refresh(app).await
    {
        tracing::warn!(%e, "Network settings refresh deferred");
    }
    Ok(json!({"count":count}))
}
