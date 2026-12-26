use super::{
    BLOCK_UNAVAILABLE, RpcValue, Swept, Transfer,
    client::{post_rpc, request},
    rpc,
};
use crate::{App, blockchain::decoder::number};
use alloy::sol_types::SolEvent;
use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sonic_rs::{JsonValueTrait, Value as ScanValue};

pub async fn block_number(app: &App, chain: i32) -> Result<i64> {
    let result = rpc(app, chain, "eth_blockNumber", json!([])).await?;
    let height = number(&result)?;
    ensure!(height >= 0, "RPC_ERROR");
    Ok(height)
}

// Only the scanner's block, log and block-receipt reads use this path.
// Single-transaction receipts still go through rpc() for provider agreement.
pub(in crate::blockchain) async fn scan_rpc(
    app: &App,
    chain: i32,
    method: &str,
    params: Value,
) -> Result<ScanValue> {
    let reply: ScanValue = post_rpc(app, chain, &request(method, &params)).await?;
    ensure!(reply["error"].is_null(), "RPC_ERROR");
    Ok(reply["result"].clone())
}

async fn batch_results(app: &App, chain: i32, requests: Vec<Value>) -> Result<Vec<ScanValue>> {
    let reply: ScanValue = post_rpc(app, chain, &Value::Array(requests)).await?;
    let replies = reply.items().context("RPC_ERROR")?;
    Ok(replies.iter().map(|r| r["result"].clone()).collect())
}

pub(in crate::blockchain) fn log_filter(block: &ScanValue) -> Value {
    json!([{"blockHash":block["hash"], "topics":[[Transfer::SIGNATURE_HASH,Swept::SIGNATURE_HASH]]}])
}

pub(in crate::blockchain) async fn batch_logs(
    app: &App,
    chain: i32,
    blocks: &[ScanValue],
) -> Result<Vec<ScanValue>> {
    let requests = blocks
        .iter()
        .enumerate()
        .map(|(id, block)| {
            json!({"jsonrpc":"2.0", "id":id, "method":"eth_getLogs", "params":log_filter(block)})
        })
        .collect();
    batch_results(app, chain, requests).await
}

pub(in crate::blockchain) async fn blocks(
    app: &App,
    chain: i32,
    first: i64,
    head: i64,
    full: bool,
) -> Result<Vec<ScanValue>> {
    // Hosted nodes limit both the calls in a batch and the size of its reply.
    let batch_size = if app.networks.live { 16 } else { 128 };
    let mut last = head.min(first.saturating_add(batch_size - 1));
    while last > first {
        let requests = (first..=last)
            .map(|height| {
                json!({
                    "jsonrpc": "2.0", "id": height, "method": "eth_getBlockByNumber",
                    "params": [format!("0x{height:x}"), full]
                })
            })
            .collect();
        match batch_results(app, chain, requests).await {
            Ok(blocks) => return Ok(blocks),
            Err(e)
                if e.downcast_ref::<reqwest::Error>().is_some_and(|err| {
                    err.is_connect()
                        || err.is_timeout()
                        || err.status() == Some(StatusCode::TOO_MANY_REQUESTS)
                }) =>
            {
                return Err(e);
            }
            Err(e) => {
                tracing::debug!(chain, first, last, %e, "Reducing block batch");
                last = first + (last - first) / 2;
            }
        }
    }
    let params = json!([format!("0x{first:x}"), full]);
    let block = scan_rpc(app, chain, "eth_getBlockByNumber", params).await?;
    // A load-balanced provider can announce a height before every node has the block.
    ensure!(block.is_object(), BLOCK_UNAVAILABLE);
    Ok(vec![block])
}
