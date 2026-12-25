mod preview;

use super::confirmations::{self, Policy};
use super::rpc::{
    BLOCK_UNAVAILABLE, RpcValue, batch_logs, block_number, blocks, corroborate, log_filter, rpc,
    scan_rpc,
};
use super::{
    decoder::{Direction, Movement, native_event, number, token_events},
    ingestion::{self, Matched},
    receiver_filter::BatchFilter,
};
use crate::{App, field, storage};
use alloy::{
    primitives::{Bloom, BloomInput},
    providers::{Provider, ProviderBuilder, WsConnect},
    sol_types::SolEvent,
};
use anyhow::{Context, Result, bail, ensure};
use preview::PreviewCache;
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, Set,
    sea_query::{Expr, OnConflict},
};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::json;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};
use std::{collections::BTreeSet, time::Duration};
use storage::bytes::Bytes32;
use storage::entity::{
    confirmation_policies, confirmation_policies::Column as C, cursor_state, pending_transfers,
    rpc_networks,
};
use tokio::sync::{broadcast::error::RecvError, watch};

const POLL_INTERVAL: Duration = Duration::from_millis(900);
/// Hosted nodes bill each request. A WebSocket endpoint still wakes the scan sooner.
const LIVE_INTERVAL: Duration = Duration::from_secs(2);

/// Time between head samples when an owner has not chosen one.
pub(super) fn default_interval(live: bool) -> Duration {
    if live { LIVE_INTERVAL } else { POLL_INTERVAL }
}

// A few live networks report an empty bloom even when the block has logs.
fn local_empty_bloom(block: &Value) -> bool {
    block["logsBloom"]
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .is_some_and(|s| s.len() == 512 && s.bytes().all(|b| b == b'0'))
}

fn verified_receipts<'a>(block: &Value, receipts: &'a Value) -> Result<&'a [Value]> {
    let transactions = block["transactions"].as_array().context("RPC_ERROR")?;
    let receipts = receipts.as_array().context("RPC_ERROR")?;
    ensure!(transactions.len() == receipts.len(), "INCOMPLETE_RECEIPTS");
    for (tx, receipt) in transactions.iter().zip(receipts) {
        ensure!(
            receipt["blockHash"] == block["hash"]
                && receipt["transactionHash"] == tx.field("hash")?,
            "CHAIN_REORG"
        );
        ensure!(
            matches!(receipt["status"].as_str(), Some("0x0" | "0x1")),
            "RPC_ERROR"
        );
    }
    Ok(receipts)
}

fn filtered_events(deployer: &str, block: &Value, logs: &Value) -> Result<Vec<Movement>> {
    let transactions = block["transactions"].as_array().context("RPC_ERROR")?;
    let rows = logs.as_array().context("RPC_ERROR")?;
    // Some nodes silently return [] when their log index lags the block.
    // A positive bloom is only a hint, so check the receipts in this case.
    if rows.is_empty()
        && let Some(bloom) = block["logsBloom"]
            .as_str()
            .and_then(|value| value.parse::<Bloom>().ok())
        && [
            super::rpc::Transfer::SIGNATURE_HASH,
            super::rpc::Swept::SIGNATURE_HASH,
        ]
        .iter()
        .any(|topic| bloom.contains_input(BloomInput::Raw(topic.as_slice())))
    {
        bail!("INCOMPLETE_LOGS");
    }
    for log in rows {
        let position = usize::try_from(number(&log["transactionIndex"])?)?;
        let tx = transactions.get(position).context("INCOMPLETE_BLOCK")?;
        ensure!(
            log["blockHash"] == block["hash"]
                && log["removed"] != true
                && tx.field("hash")? == log.field("transactionHash")?,
            "RPC_ERROR"
        );
    }
    let mut events = Vec::new();
    token_events(deployer, logs, &mut events)?;
    Ok(events)
}

async fn match_events(
    app: &App,
    filter: &BatchFilter,
    chain: i32,
    block: &Value,
    logs: Option<&Value>,
) -> Result<Vec<Matched>> {
    let transactions = block["transactions"].as_array().context("RPC_ERROR")?;
    let deployer = field(&app.networks.get(chain)?.deployment, "deployer")?;
    let filtered = if let Some(logs) = logs {
        filtered_events(deployer, block, logs)
    } else if !app.networks.live && local_empty_bloom(block) {
        Ok(Vec::new())
    } else {
        scan_rpc(app, chain, "eth_getLogs", log_filter(block))
            .await
            .and_then(|logs| filtered_events(deployer, block, &logs))
    };
    // Only download whole-block receipts when the narrower request failed.
    // Discard partial decoding before changing sources.
    let (mut events, have_receipts) = match filtered {
        Ok(mut events) => {
            for tx in transactions {
                native_event(tx, &mut events)?;
            }
            (events, false)
        }
        Err(error) => {
            tracing::debug!(chain, %error, "Falling back to block receipts");
            let receipts =
                scan_rpc(app, chain, "eth_getBlockReceipts", json!([block["number"]])).await?;
            let mut events = Vec::new();
            for (tx, receipt) in transactions
                .iter()
                .zip(verified_receipts(block, &receipts)?)
            {
                if receipt["status"] == "0x1" {
                    native_event(tx, &mut events)?;
                    token_events(deployer, &receipt["logs"], &mut events)?;
                }
            }
            (events, true)
        }
    };
    app.receiver_filter
        .retain(&app.db, filter, &mut events)
        .await;
    events.sort_by_key(|event| (event.position, event.idx));
    let mut matches = Vec::new();
    for batch in events.chunks(256) {
        for event in ingestion::match_batch(&app.db, batch).await? {
            if !have_receipts && event.movement.idx == -1 {
                let hash = event.movement.tx;
                let r = rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
                ensure!(
                    r["blockHash"] == block.field("hash")? && r["transactionHash"] == json!(hash),
                    "CHAIN_REORG"
                );
                ensure!(
                    matches!(r["status"].as_str(), Some("0x0" | "0x1")),
                    "RPC_ERROR"
                );
                if r["status"] != "0x1" {
                    continue;
                }
            }
            matches.push(event);
        }
    }
    Ok(matches)
}

async fn advance(
    db: &impl ConnectionTrait,
    previous: Option<&cursor_state::Model>,
    next: &cursor_state::Model,
) -> Result<()> {
    use cursor_state::Column;
    let applied = if let Some(previous) = previous {
        cursor_state::Entity::update_many()
            .filter(Column::Chain.eq(next.chain))
            .filter(Column::Height.eq(previous.height))
            .filter(Column::Hash.eq(previous.hash))
            .col_expr(Column::Height, Expr::val(next.height))
            .col_expr(Column::Hash, Expr::val(next.hash))
            .exec(db)
            .await?
            .rows_affected
    } else {
        cursor_state::Entity::insert(cursor_state::ActiveModel {
            chain: Set(next.chain),
            height: Set(next.height),
            hash: Set(next.hash),
        })
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?
    };
    ensure!(applied == 1, "CURSOR_CONFLICT");
    Ok(())
}

async fn scan_events(
    app: &App,
    chain: i32,
    batch: &[Value],
    filter: &BatchFilter,
) -> Result<Vec<Vec<Matched>>> {
    // Networks with several blocks a second outrun one hosted log query at a time.
    let width = if app.networks.live { 8 } else { 1 };
    let mut matched = Vec::with_capacity(batch.len());
    for group in batch.chunks(width) {
        // Preserve one blockHash filter per block. A rejected or incomplete
        // batch falls back to the single-request path for the entire group.
        let logs = if app.networks.get(chain)?.public_rpc && group.len() > 1 {
            batch_logs(app, chain, group).await.ok()
        } else {
            None
        };
        let reads = group.iter().enumerate().map(|(index, block)| {
            match_events(
                app,
                filter,
                chain,
                block,
                logs.as_ref().map(|rows| &rows[index]),
            )
        });
        matched.extend(futures_util::future::try_join_all(reads).await?);
    }
    Ok(matched)
}

enum Scan<'a> {
    Preview,
    Settle { checked_tip: Option<&'a Value> },
}

async fn scan_batch(
    app: &App,
    chain: i32,
    cursor: &mut Option<cursor_state::Model>,
    head: i64,
    policy: &Policy,
    cache: &mut PreviewCache,
    scan: Scan<'_>,
) -> Result<()> {
    let start_block = app.networks.get(chain)?.start_block;
    let first = cursor.as_ref().map_or(start_block, |c| c.height + 1);
    let preview = matches!(scan, Scan::Preview);
    let cached = match scan {
        Scan::Preview => None,
        Scan::Settle { checked_tip } => {
            cache
                .confirmed(app, chain, first, head, checked_tip)
                .await?
        }
    };
    let reused = cached.is_some();
    let batch = match cached {
        Some(headers) => headers,
        None => blocks(app, chain, first, head, true).await?,
    };
    let last = first + batch.len() as i64 - 1;
    let mut parent = cursor.as_ref().map(|c| c.hash);
    let mut headers = Vec::with_capacity(batch.len());
    for (height, block) in (first..=last).zip(&batch) {
        ensure!(number(&block["number"])? == height, "RPC_ERROR");
        ensure!(
            parent.is_none_or(|hash| block["parentHash"] == hash.to_string()),
            "CHAIN_REORG"
        );
        let hash: Bytes32 = block.field("hash")?.parse()?;
        parent = Some(hash);
        let observed = number(&block["timestamp"])?;
        headers.push((
            cursor_state::Model {
                chain,
                height,
                hash,
            },
            observed,
        ));
    }
    let filter = BatchFilter::new();
    // Cached payments go through the same corroborate / take path as manual submissions.
    let matched = if reused {
        (0..batch.len()).map(|_| Vec::new()).collect()
    } else {
        scan_events(app, chain, &batch, &filter).await?
    };
    let mut observations: Vec<_> = headers
        .into_iter()
        .zip(matched)
        .map(|((block, observed), matches)| (block, observed, matches))
        .collect();
    let next = observations.last().context("RPC_ERROR")?.0.clone();
    let mut vetted = BTreeSet::new();
    if !preview {
        // take() can restore a staged transfer missing from the current RPC response.
        let staged = if policy.pending {
            use pending_transfers::Column as P;
            pending_transfers::Entity::find()
                .filter(P::Chain.eq(chain))
                .filter(P::Block.between(first, last))
                .all(&app.db)
                .await?
        } else {
            Vec::new()
        };
        for (block, _, matches) in &observations {
            let mut payments: Vec<_> = matches.iter().map(|m| m.movement.clone()).collect();
            for row in &staged {
                if row.block == block.height && row.block_hash == block.hash {
                    let movement: Movement = serde_json::from_value(row.movement.clone())?;
                    if !payments.contains(&movement) {
                        payments.push(movement);
                    }
                }
            }
            let payments: Vec<_> = payments.iter().collect();
            corroborate(app, chain, &json!(block.hash), &payments, reused).await?;
            vetted.extend(payments.iter().map(|m| (m.tx, m.idx)));
        }
        let incoming = observations
            .iter()
            .flat_map(|(_, _, matches)| matches)
            .filter(|event| event.movement.direction == Direction::Incoming)
            .map(|event| event.order.as_str())
            .chain(
                staged
                    .iter()
                    .filter(|row| row.incoming)
                    .map(|row| row.order_id.as_str()),
            )
            .collect();
        ingestion::refresh_rates(app, incoming).await?;
    }
    let tx = app.db.begin().await?;
    let settled = policy.lock(&tx, chain).await?;
    if preview {
        ensure!(first > settled, "CURSOR_CONFLICT");
        // The window must continue from the cursor this pass started with, or from settled blocks.
        let mut expected = Condition::any().add(C::Seen.lte(settled));
        if let Some(cursor) = &cursor {
            expected = expected.add(
                Condition::all()
                    .add(C::Seen.eq(first - 1))
                    .add(C::SeenHash.eq(cursor.hash)),
            );
        }
        let changed = confirmation_policies::Entity::update_many()
            .set(confirmation_policies::ActiveModel {
                seen: Set(last),
                seen_hash: Set(Some(next.hash)),
                ..Default::default()
            })
            .filter(C::Chain.eq(chain))
            .filter(expected)
            .exec(&tx)
            .await?;
        ensure!(changed.rows_affected == 1, "CURSOR_CONFLICT");
        for (block, _, matches) in observations {
            confirmations::stage(&tx, &block, &matches).await?;
        }
    } else {
        advance(&tx, cursor.as_ref(), &next).await?;
        use pending_transfers::Column as P;
        let pending = pending_transfers::Entity::find()
            .select_only()
            .column(P::Block)
            .distinct()
            .filter(P::Chain.eq(chain))
            .filter(P::Block.between(first, last))
            .into_tuple::<i64>()
            .all(&tx)
            .await?;
        for height in pending {
            let (block, _, matches) = &mut observations[(height - first) as usize];
            confirmations::take(&tx, block, matches).await?;
            // A row staged after the check above waits for the next pass.
            ensure!(
                matches
                    .iter()
                    .all(|m| vetted.contains(&(m.movement.tx, m.movement.idx))),
                "CONFLICT"
            );
        }
        for (block, observed, matches) in observations {
            if !matches.is_empty() {
                ingestion::apply(&tx, chain, block.height, observed, &matches).await?;
            }
        }
        metrics::counter!("rillpay_blocks_total","chain"=>chain.to_string())
            .increment(batch.len() as u64);
    }
    tx.commit().await?;
    if preview {
        cache.remember(&batch, &filter)?;
    } else {
        cache.discard_through(last);
    }
    *cursor = Some(next);
    Ok(())
}

async fn subscribe(url: &url::Url, live: bool, heads: &watch::Sender<Option<i64>>) -> Result<()> {
    let provider = ProviderBuilder::new()
        .connect_ws(WsConnect::new(url.as_str()))
        .await?;
    let mut subscription = provider.subscribe_blocks().await?;
    // A height is a wake-up hint. Re-read the head on reconnect or subscription lag.
    heads.send_replace(None);
    loop {
        let hint = match subscription.recv().await {
            // Confirmations are counted from the head, so on a live network it must come
            // from an endpoint whose chain ID was checked. The subscription only wakes us.
            Ok(header) if !live => i64::try_from(header.number).ok(),
            Ok(_) | Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => bail!("HEAD_SUBSCRIPTION_CLOSED"),
        };
        heads.send_replace(hint);
    }
}

async fn listen(app: &App, chain: i32, heads: watch::Sender<Option<i64>>) {
    let live = app.networks.live;
    let network = app.networks.get(chain).expect("active scanner");
    let Some(url) = network.ws.as_ref() else {
        // Polling is enough. Keep the sender open, or its receiver would never wait.
        return std::future::pending().await;
    };
    let mut disabled = network.runtime.ws_disabled.subscribe();
    loop {
        if disabled.wait_for(|off| !off).await.is_err() {
            return;
        }
        let result = tokio::select! {
            result = subscribe(url, live, &heads) => result,
            _ = disabled.changed() => {
                heads.send_replace(None);
                continue;
            }
        };
        if let Err(e) = result {
            if live {
                // Connection errors can quote the URL, which may contain an API key.
                tracing::warn!(chain, "Block subscription interrupted, polling instead");
            } else {
                tracing::warn!(chain, %e, "Block subscription interrupted");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

// Sampling must continue while a backfill is busy. Only fresh observations
// wake the scanner. Redis retains the last sample for diagnostics only.
async fn sample_heads(
    app: &App,
    chain: i32,
    mut hints: watch::Receiver<Option<i64>>,
    heads: watch::Sender<i64>,
) {
    let mut hint = None;
    let mut last_report = None;
    loop {
        let result = match hint {
            Some(height) => Ok(height),
            None => block_number(app, chain).await,
        };
        match result {
            Ok(head) => {
                heads.send_replace(head);
                if last_report.is_none_or(|(height, at): (i64, std::time::Instant)| {
                    height != head || at.elapsed() >= Duration::from_secs(5)
                }) {
                    last_report = Some((head, std::time::Instant::now()));
                    let sample = json!({"height":head,"updated":chrono::Utc::now()});
                    let _ = tokio::time::timeout(
                        Duration::from_millis(100),
                        redis::AsyncCommands::set_ex::<_, _, ()>(
                            &mut app.cache.clone(),
                            format!("chain:head:{chain}"),
                            sample.to_string(),
                            300,
                        ),
                    )
                    .await;
                }
            }
            Err(e) => {
                tracing::warn!(chain, %e, "Head sample unavailable");
                metrics::counter!("rillpay_scan_errors_total").increment(1);
            }
        }
        let interval = super::settings::interval(app, chain);
        hint = match tokio::time::timeout(interval, hints.changed()).await {
            Ok(Ok(())) => *hints.borrow_and_update(),
            _ => None,
        };
    }
}

// Only newly imported, unused networks opt into this one-time shortcut.
// Until the boundary is durable, settings::accepting excludes the network.
pub(crate) async fn initialize_cursor(app: &App, chain: i32) -> Result<()> {
    let row = rpc_networks::Entity::find_by_id(chain)
        .one(&app.db)
        .await?
        .context("INVALID_CHAIN")?;
    ensure!(!row.disabled, "NETWORK_UNAVAILABLE");
    if !row.start_at_head {
        return Ok(());
    }
    let policy = Policy::load(&app.db, chain).await?;
    // A previously idle scanner may already have previewed empty blocks.
    // Never jump past a staged payment.
    ensure!(!policy.pending, "CONFLICT");
    let head = block_number(app, chain).await?;
    let ready = policy.ready(app, chain, head).await?;
    let height = ready - 1;
    let previous = cursor_state::Entity::find_by_id(chain).one(&app.db).await?;
    let last = previous
        .as_ref()
        .map_or(app.networks.get(chain)?.start_block - 1, |c| c.height);
    ensure!(ready > 0 && ready >= last, BLOCK_UNAVAILABLE);
    let boundary = if height > last {
        let block = scan_rpc(
            app,
            chain,
            "eth_getBlockByNumber",
            json!([format!("0x{height:x}"), false]),
        )
        .await?;
        Some(cursor_state::Model {
            chain,
            height,
            hash: block.field("hash")?.parse()?,
        })
    } else {
        None
    };
    let tx = app.db.begin().await?;
    let locked = policy.lock(&tx, chain).await?;
    ensure!(
        locked == previous.as_ref().map_or(0, |c| c.height),
        "CURSOR_CONFLICT"
    );
    let changed = rpc_networks::Entity::update_many()
        .filter(rpc_networks::Column::Chain.eq(chain))
        .filter(rpc_networks::Column::Disabled.eq(false))
        .filter(rpc_networks::Column::StartAtHead.eq(true))
        .col_expr(rpc_networks::Column::StartAtHead, Expr::val(false))
        .exec(&tx)
        .await?;
    ensure!(changed.rows_affected == 1, "CURSOR_CONFLICT");
    if let Some(next) = boundary {
        advance(&tx, previous.as_ref(), &next).await?;
    }
    tx.commit().await?;
    Ok(())
}

// Even a stationary tip can be replaced. Throttle only idle polls, and
// always refresh before extending the window or settling a new block.
fn needs_tip_check(
    previous: &Option<(cursor_state::Model, std::time::Instant)>,
    tip: &cursor_state::Model,
    head: i64,
    ready: i64,
    settled: i64,
) -> bool {
    head != tip.height
        || ready > settled
        || !previous
            .as_ref()
            .is_some_and(|(last, at)| last == tip && at.elapsed() < Duration::from_secs(5))
}

async fn follow(app: &App, chain: i32, heads: &mut watch::Receiver<i64>) -> Result<()> {
    initialize_cursor(app, chain).await?;
    let mut cursor = cursor_state::Entity::find_by_id(chain).one(&app.db).await?;
    let lag = metrics::gauge!("rillpay_block_lag","chain"=>chain.to_string());
    let mut last_mined = std::time::Instant::now();
    let live = app.networks.live;
    let mine = !live && std::env::var("RILLPAY_MINE_PENDING").as_deref() == Ok("1");
    let origin = app.networks.get(chain)?.start_block - 1;
    let mut cache = PreviewCache::default();
    let mut last_check = None;
    loop {
        heads.changed().await?;
        let head = *heads.borrow_and_update();
        let policy = Policy::load(&app.db, chain).await?;
        let settled = cursor.as_ref().map_or(0, |c| c.height);
        let mut seen = policy.seen.clone().filter(|c| c.height > settled);
        cache.sync(&policy);
        let (ready, final_header) = match policy
            .ready_with_header(app, chain, head, Some(settled))
            .await
        {
            Ok(boundary) => boundary,
            Err(e) => {
                tracing::warn!(chain,%e,"Waiting for finality");
                (settled, None)
            }
        };
        let mut checked_tip = None;
        if let Some(tip) = &seen
            && needs_tip_check(&last_check, tip, head, ready, settled)
        {
            let canonical = if let Some(header) = &final_header
                && number(&header["number"])? == tip.height
            {
                header
            } else {
                checked_tip = Some(
                    scan_rpc(
                        app,
                        chain,
                        "eth_getBlockByNumber",
                        json!([format!("0x{:x}", tip.height), false]),
                    )
                    .await?,
                );
                checked_tip.as_ref().context(BLOCK_UNAVAILABLE)?
            };
            // A node that is behind does not know the tip yet. That is not a reorg.
            ensure!(!live || canonical.is_object(), BLOCK_UNAVAILABLE);
            if canonical["hash"] != tip.hash.to_string() {
                // The unsettled window can be rebuilt without reversing any ledger entries.
                let tx = app.db.begin().await?;
                ensure!(policy.lock(&tx, chain).await? == settled, "CURSOR_CONFLICT");
                pending_transfers::Entity::delete_many()
                    .filter(pending_transfers::Column::Chain.eq(chain))
                    .exec(&tx)
                    .await?;
                confirmation_policies::Entity::update(confirmation_policies::ActiveModel {
                    chain: Set(chain),
                    seen: Set(0),
                    seen_hash: Set(None),
                    ..Default::default()
                })
                .exec_without_returning(&tx)
                .await?;
                tx.commit().await?;
                seen = None;
                cache = PreviewCache::default();
                cache.sync(&policy);
                last_check = None;
            } else {
                last_check = Some((tip.clone(), std::time::Instant::now()));
            }
        }
        // cursor_state tracks settled blocks only. A second pass exposes live receipts
        // without making unconfirmed funds available to the ledger or sweeper.
        while cursor.as_ref().map_or(origin, |c| c.height) < ready {
            scan_batch(
                app,
                chain,
                &mut cursor,
                ready,
                &policy,
                &mut cache,
                Scan::Settle {
                    checked_tip: final_header.as_ref().or(checked_tip.as_ref()),
                },
            )
            .await?;
        }
        if seen.as_ref().is_none_or(|c| c.height <= ready) {
            seen = cursor.clone();
        }
        while seen.as_ref().map_or(origin, |c| c.height) < head {
            scan_batch(
                app,
                chain,
                &mut seen,
                head,
                &policy,
                &mut cache,
                Scan::Preview,
            )
            .await?;
            if let Some(tip) = &seen {
                last_check = Some((tip.clone(), std::time::Instant::now()));
            }
        }
        lag.set((head - seen.as_ref().map_or(origin, |c| c.height)).max(0) as f64);
        if mine && policy.pending && last_mined.elapsed() >= Duration::from_secs(1) {
            last_mined = std::time::Instant::now();
            ensure!(
                rpc(app, chain, "eth_chainId", json!([])).await? == "0x7a69",
                "NETWORK_UNAVAILABLE"
            );
            rpc(app, chain, "anvil_mine", json!(["0x1"])).await?;
        }
    }
}

pub async fn watch(app: App, chain: i32) {
    let net = app.networks.get(chain).expect("Configured scanner network");
    net.runtime.while_running(|| run(&app, chain)).await;
}

async fn run(app: &App, chain: i32) {
    let (hints, wakeups) = watch::channel(None);
    let (heads, mut updates) = watch::channel(0);
    let scanner = async {
        loop {
            match follow(app, chain, &mut updates).await {
                Err(e) if e.to_string() == BLOCK_UNAVAILABLE => {
                    tracing::debug!(chain, "Waiting for the node to serve the new block");
                }
                Err(e) => {
                    tracing::error!(chain,%e,"Chain scan delayed");
                    metrics::counter!("rillpay_scan_errors_total").increment(1);
                }
                Ok(()) => {}
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    };
    tokio::join!(
        listen(app, chain, hints),
        sample_heads(app, chain, wakeups, heads),
        scanner
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonic_rs::json;

    #[test]
    fn repeated_head_can_only_skip_recent_idle_checks() {
        let tip = cursor_state::Model {
            chain: 56,
            height: 100,
            hash: Bytes32(alloy::primitives::B256::ZERO),
        };
        let now = std::time::Instant::now();
        let last = Some((tip.clone(), now));
        assert!(!needs_tip_check(&last, &tip, 100, 90, 90));
        assert!(needs_tip_check(&last, &tip, 101, 90, 90));
        assert!(needs_tip_check(&last, &tip, 100, 91, 90));
        let old = Some((tip.clone(), now - Duration::from_secs(6)));
        assert!(needs_tip_check(&old, &tip, 100, 90, 90));
    }

    #[test]
    fn invalid_log_evidence_requires_receipt_fallback() {
        let mut block = json!({"hash":"block", "transactions":[{"hash":"tx"}]});
        let logs = json!([{"blockHash":"block","transactionIndex":"0x0","transactionHash":"other","topics":[]}]);
        assert!(filtered_events("", &block, &logs).is_err());
        assert!(filtered_events("", &block, &json!([])).is_ok());
        let mut bloom = Bloom::default();
        bloom.accrue(BloomInput::Raw(
            crate::blockchain::rpc::Transfer::SIGNATURE_HASH.as_slice(),
        ));
        block["logsBloom"] = json!(bloom);
        assert!(filtered_events("", &block, &json!([])).is_err());
    }

    #[test]
    fn block_receipts_must_cover_the_same_transactions_and_fork() {
        let block = json!({"hash":"block", "transactions":[{"hash":"a"},{"hash":"b"}]});
        let a = json!({"blockHash":"block","transactionHash":"a","status":"0x1"});
        let mut b = json!({"blockHash":"block","transactionHash":"b","status":"0x0"});
        assert!(verified_receipts(&block, &json!([a, b])).is_ok());
        assert!(verified_receipts(&block, &json!([a])).is_err());
        assert!(verified_receipts(&block, &json!([a, a])).is_err());
        b["blockHash"] = json!("fork");
        assert!(verified_receipts(&block, &json!([a, b])).is_err());
    }
}
