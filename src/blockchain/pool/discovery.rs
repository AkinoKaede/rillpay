use crate::{
    App, bounded_json,
    networks::{Network, catalog_entry},
    storage::entity::rpc_networks as chains,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, Set, TransactionTrait};
use serde_json::{Value, json};
use std::time::Duration;

async fn download(app: &App, url: &str) -> Result<String> {
    let mut response = app.http.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 12 * 1024 * 1024,
            "RESPONSE_TOO_LARGE"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(bytes)?)
}

async fn chainlist(app: &App) -> Result<Value> {
    let response = app
        .http
        .get("https://chainlist.org/rpcs.json")
        .send()
        .await?
        .error_for_status()?;
    bounded_json(response, 10 * 1024 * 1024).await
}

async fn compare(app: &App, slug: &str) -> Result<Vec<String>> {
    let html = download(
        app,
        &format!("https://www.comparenodes.com/protocols/{slug}/"),
    )
    .await?;
    let data = html
        .split_once("id=\"__NEXT_DATA__\"")
        .and_then(|(_, tail)| tail.split_once('>'))
        .and_then(|(_, tail)| tail.split_once("</script>"))
        .context("DIRECTORY_FORMAT")?
        .0;
    let page: Value = serde_json::from_str(data)?;
    let rows = page
        .pointer("/props/pageProps/blockchainProps/publicEndpointTableData/tableData")
        .and_then(Value::as_array)
        .context("DIRECTORY_FORMAT")?;
    Ok(rows
        .iter()
        .filter(|v| v["chainSlug"] == slug && v["isMainnet"] == true && v["isPremium"] == false)
        .filter_map(|v| v["endpoint"].as_str().map(str::to_owned))
        .collect())
}

async fn benchmark(app: &App, slug: &str) -> Result<Vec<String>> {
    let spec=download(app,&format!("https://raw.githubusercontent.com/ChainBench/OpenChainBench/main/benchmarks/{slug}-rpc.yml")).await?;
    Ok(spec
        .lines()
        .filter_map(|line| line.trim().strip_prefix("endpoint: https://"))
        .filter(|s| !s.contains(['$', '{', ' ', '?']))
        .map(|s| format!("https://{s}"))
        .collect())
}

async fn import(app: &App, net: &Network, catalog: &Value) -> Result<Value> {
    let id = net.chain_id;
    let (compare, bench) = tokio::join!(compare(app, &net.slug), benchmark(app, &net.slug));
    let blocked = super::blocked_hosts(&app.db).await?;
    let mut entries = Vec::new();
    let mut add = |raw: &str, source: &str| {
        if let Ok(url) = super::transport::normalize(raw) {
            let host = url.host_str().unwrap_or_default();
            if blocked.iter().any(|part| host.contains(part)) {
                return;
            }
            if let Ok(node) = super::candidate(id, url.as_str(), source) {
                entries.push(node);
            }
        }
    };
    if let Some(chain) = catalog
        .as_array()
        .and_then(|chains| chains.iter().find(|c| c["chainId"] == id))
    {
        for value in chain["rpc"].as_array().into_iter().flatten() {
            if let Some(url) = value.as_str().or_else(|| value["url"].as_str()) {
                add(url, "ChainList");
            }
        }
    }
    for url in compare.unwrap_or_default() {
        add(&url, "CompareNodes");
    }
    for url in bench.unwrap_or_default() {
        add(&url, "OpenChainBench");
    }
    ensure!(!entries.is_empty(), "DIRECTORY_UNAVAILABLE");
    let tx = app.db.begin().await?;
    let added = super::insert(&tx, entries).await?;
    chains::Entity::update(chains::ActiveModel {
        chain: Set(id),
        discovered_at: Set(Some(chrono::Utc::now().fixed_offset())),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;
    tx.commit().await?;
    Ok(json!({"count":added}))
}

pub(crate) async fn refresh(app: &App, id: i32) -> Result<Value> {
    let net = catalog_entry(id).context("INVALID_CHAIN")?;
    import(app, net, &chainlist(app).await.unwrap_or_default()).await
}

pub async fn worker(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        use chains::Column as C;
        if let Ok(rows) = chains::Entity::find()
            .filter(C::Monitoring.eq(true))
            .filter(C::Disabled.eq(false))
            .filter(
                Condition::any()
                    .add(C::DiscoveredAt.is_null())
                    .add(C::DiscoveredAt.lt(chrono::Utc::now() - chrono::Duration::minutes(15))),
            )
            .all(&app.db)
            .await
            && !rows.is_empty()
        {
            let data = chainlist(&app).await.unwrap_or_default();
            let app = &app;
            let data = &data;
            stream::iter(rows)
                .for_each_concurrent(2, |row| async move {
                    let id = row.chain;
                    if let Some(net) = catalog_entry(id)
                        && import(app, net, data).await.is_err()
                    {
                        tracing::warn!(id, "RPC directory unavailable");
                    }
                })
                .await;
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(30), &mut stop).await {
            break;
        }
    }
}
