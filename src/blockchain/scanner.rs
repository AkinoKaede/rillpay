use super::confirmations::{self, Policy};
use super::rpc::{
    BLOCK_UNAVAILABLE, batch_logs, block_number, blocks, corroborate, log_filter, rpc,
};
use super::{
    decoder::{Direction, Movement, native_event, number, token_events},
    ingestion::{self, Matched},
    receiver_filter::BatchFilter,
};
use crate::{App, field, storage};
use alloy::providers::{Provider, ProviderBuilder, WsConnect};
use anyhow::{Context, Result, bail, ensure};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, Set,
    sea_query::{Expr, OnConflict},
};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::{Value, json};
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

async fn collect_logs(
    app: &App,
    chain: i32,
    block: &Value,
    events: &mut Vec<Movement>,
) -> Result<()> {
    // An empty bloom proves that a local block has no Transfer or Swept log. Some real
    // networks, such as Avalanche, report an empty bloom for blocks that do have logs.
    if !app.networks.live
        && let Some(bloom) = block["logsBloom"]
            .as_str()
            .and_then(|s| s.strip_prefix("0x"))
        && bloom.len() == 512
        && bloom.bytes().all(|b| b == b'0')
    {
        return Ok(());
    }
    // Include unregistered ERC-20 contracts in backfills as well as live receipts.
    let logs = rpc(app, chain, "eth_getLogs", log_filter(block)).await?;
    let deployment = &app.networks.get(chain)?.deployment;
    token_events(field(deployment, "deployer")?, &logs, events)
}

fn verified_receipts<'a>(block: &Value, receipts: &'a Value) -> Result<&'a [Value]> {
    let transactions = block["transactions"].as_array().context("RPC_ERROR")?;
    let receipts = receipts.as_array().context("RPC_ERROR")?;
    ensure!(transactions.len() == receipts.len(), "INCOMPLETE_RECEIPTS");
    for (tx, receipt) in transactions.iter().zip(receipts) {
        ensure!(
            receipt["blockHash"] == block["hash"]
                && receipt["transactionHash"] == field(tx, "hash")?,
            "CHAIN_REORG"
        );
        ensure!(
            matches!(receipt["status"].as_str(), Some("0x0" | "0x1")),
            "RPC_ERROR"
        );
    }
    Ok(receipts)
}

async fn match_events(
    app: &App,
    filter: &BatchFilter,
    chain: i32,
    block: &Value,
    receipts: Option<&Value>,
    logs: Option<&Value>,
) -> Result<Vec<Matched>> {
    let mut events = Vec::new();
    let transactions = block["transactions"].as_array().context("RPC_ERROR")?;
    // Block receipts are an optimization. If they do not match the block, for example
    // because another node answered, read the logs by block hash instead.
    let receipts = receipts.and_then(|r| verified_receipts(block, r).ok());
    if let Some(verified) = receipts {
        for (tx, receipt) in transactions.iter().zip(verified) {
            if receipt["status"] == "0x1" {
                native_event(tx, &mut events)?;
            }
        }
        for receipt in verified {
            if receipt["status"] == "0x1" {
                token_events(
                    field(&app.networks.get(chain)?.deployment, "deployer")?,
                    &receipt["logs"],
                    &mut events,
                )?;
            }
        }
    } else {
        for tx in transactions {
            native_event(tx, &mut events)?;
        }
        if let Some(logs) = logs {
            token_events(
                field(&app.networks.get(chain)?.deployment, "deployer")?,
                logs,
                &mut events,
            )?;
        } else {
            collect_logs(app, chain, block, &mut events).await?;
        }
    }
    app.receiver_filter
        .retain(&app.db, filter, &mut events)
        .await;
    events.sort_by_key(|event| (event.position, event.idx));
    let mut matches = Vec::new();
    for batch in events.chunks(256) {
        for event in ingestion::match_batch(&app.db, batch).await? {
            if receipts.is_none() && event.movement.idx == -1 {
                let hash = event.movement.tx;
                let r = rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
                ensure!(
                    r["blockHash"] == block["hash"] && r["transactionHash"] == json!(hash),
                    "CHAIN_REORG"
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

async fn scan_batch(
    app: &App,
    chain: i32,
    cursor: &mut Option<cursor_state::Model>,
    head: i64,
    policy: &Policy,
    preview: bool,
) -> Result<()> {
    let start_block = app.networks.get(chain)?.start_block;
    let first = cursor.as_ref().map_or(start_block, |c| c.height + 1);
    // For a live head fetch execution results alongside the block. Backfills and
    // nodes without block receipts use filtered logs and matched native receipts.
    let (batch, receipts) = tokio::join!(blocks(app, chain, first, head), async {
        if first != head {
            return None;
        }
        rpc(
            app,
            chain,
            "eth_getBlockReceipts",
            json!([format!("0x{first:x}")]),
        )
        .await
        .ok()
        .filter(Value::is_array)
    });
    let batch = batch?;
    let last = first + batch.len() as i64 - 1;
    let mut parent = cursor.as_ref().map(|c| c.hash);
    let mut headers = Vec::with_capacity(batch.len());
    for (height, block) in (first..=last).zip(&batch) {
        ensure!(number(&block["number"])? == height, "RPC_ERROR");
        ensure!(
            parent.is_none_or(|hash| block["parentHash"] == json!(hash)),
            "CHAIN_REORG"
        );
        let hash: Bytes32 = field(block, "hash")?.parse()?;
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
                &filter,
                chain,
                block,
                receipts.as_ref(),
                logs.as_ref().map(|rows| &rows[index]),
            )
        });
        matched.extend(futures_util::future::try_join_all(reads).await?);
    }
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
            corroborate(app, chain, &json!(block.hash), &payments).await?;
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
    let Some(url) = app.networks.get(chain).ok().and_then(|n| n.ws.as_ref()) else {
        // Polling is enough. Keep the sender open, or its receiver would never wait.
        return std::future::pending().await;
    };
    loop {
        if let Err(e) = subscribe(url, live, &heads).await {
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
        let block = rpc(
            app,
            chain,
            "eth_getBlockByNumber",
            json!([format!("0x{height:x}"), false]),
        )
        .await?;
        Some(cursor_state::Model {
            chain,
            height,
            hash: field(&block, "hash")?.parse()?,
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

async fn follow(app: &App, chain: i32, heads: &mut watch::Receiver<i64>) -> Result<()> {
    initialize_cursor(app, chain).await?;
    let mut cursor = cursor_state::Entity::find_by_id(chain).one(&app.db).await?;
    let lag = metrics::gauge!("rillpay_block_lag","chain"=>chain.to_string());
    let mut last_mined = std::time::Instant::now();
    let live = app.networks.live;
    let mine = !live && std::env::var("RILLPAY_MINE_PENDING").as_deref() == Ok("1");
    let origin = app.networks.get(chain)?.start_block - 1;
    loop {
        heads.changed().await?;
        let head = *heads.borrow_and_update();
        let policy = Policy::load(&app.db, chain).await?;
        let settled = cursor.as_ref().map_or(0, |c| c.height);
        let mut seen = policy.seen.clone().filter(|c| c.height > settled);
        if let Some(tip) = &seen {
            let canonical = rpc(
                app,
                chain,
                "eth_getBlockByNumber",
                json!([format!("0x{:x}", tip.height), false]),
            )
            .await?;
            // A node that is behind does not know the tip yet. That is not a reorg.
            ensure!(!live || canonical.is_object(), BLOCK_UNAVAILABLE);
            if canonical["hash"] != json!(tip.hash) {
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
            }
        }
        let ready = match policy.ready(app, chain, head).await {
            Ok(height) => height,
            Err(e) => {
                tracing::warn!(chain,%e,"Waiting for finality");
                settled
            }
        };
        // cursor_state tracks settled blocks only. A second pass exposes live receipts
        // without making unconfirmed funds available to the ledger or sweeper.
        while cursor.as_ref().map_or(origin, |c| c.height) < ready {
            scan_batch(app, chain, &mut cursor, ready, &policy, false).await?;
        }
        if seen.as_ref().is_none_or(|c| c.height <= ready) {
            seen = cursor.clone();
        }
        while seen.as_ref().map_or(origin, |c| c.height) < head {
            scan_batch(app, chain, &mut seen, head, &policy, true).await?;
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
