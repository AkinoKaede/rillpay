mod value;

use super::{
    decoder::{Movement, number},
    networks::{Chain, Endpoint, LOCAL_CHAIN_ID},
    providers::{SPARE_DELAY, candidates, operation, voters},
};
use crate::{App, field, rates, shared::bounded_bytes, storage};
use alloy::{
    primitives::{Address, U256, hex},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sonic_rs::{JsonValueTrait, Value as ScanValue};
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use storage::bytes::{self, Bytes32};
pub(crate) use value::RpcValue;

pub(super) const BLOCK_UNAVAILABLE: &str = "BLOCK_UNAVAILABLE";

sol! {
 function predict(bytes32 salt) external view returns(address);
 function transfer(address to,uint256 amount) external returns(bool);
 function decimals() external view returns(uint8);
 function symbol() external view returns(string);
 function availability(address[] assets) external view returns(bool[]);
 function available(address asset) external view returns(bool);
 function validDestination(address wallet) external view returns(bool);
 function allowedAssets(address token) external view returns(bool);
 function setWallets(address[] wallets);
 function wallets() external view returns(address[]);
 event Transfer(address indexed from,address indexed to,uint256 amount);
 event Swept(address indexed receiver,address indexed asset,address recipient,uint256 amount);
}
/// Largest reply a node may send. Full blocks on busy networks exceed 8 MiB in a batch.
const MAX_REPLY: usize = 32 * 1024 * 1024;
/// Dashboard nodes only serve single reads, never blocks with transactions or log ranges.
const MAX_MANAGED_REPLY: usize = 4 * 1024 * 1024;
/// Limits on how long dashboard nodes can hold up the check of one payment.
const MANAGED_WITNESSES: usize = 3;
const MANAGED_WITNESS_TIME: Duration = Duration::from_secs(3);

fn request(method: &str, params: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
}

// Endpoint URLs can contain API keys, so transport errors are stripped of them.
async fn exchange<T: RpcValue>(app: &App, endpoint: &Endpoint, payload: &Value) -> Result<T> {
    let client = endpoint
        .managed
        .as_ref()
        .map_or(&app.http, |managed| &managed.client);
    let response = client
        .post(endpoint.url.clone())
        .json(payload)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        let seconds = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok())
            .unwrap_or(15);
        endpoint.health.limited(seconds);
    }
    let response = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)?;
    let limit = if endpoint.trusted() {
        MAX_REPLY
    } else {
        MAX_MANAGED_REPLY
    };
    T::parse(&bounded_bytes(response, limit).await?)
}

fn valid_result(request: &Value, reply: &impl RpcValue) -> bool {
    if reply["id"].integer() != request["id"].as_i64() || !reply["error"].null() {
        return false;
    }
    let Some(result) = reply.member("result") else {
        return false;
    };
    match request["method"].as_str() {
        Some("eth_blockNumber") => number(result).is_ok_and(|n| n >= 0),
        Some("eth_getLogs") => result.items().is_some_and(|logs| {
            logs.iter().all(|log| {
                log["blockHash"].text() == request["params"][0]["blockHash"].as_str()
                    && log["removed"] != true
            })
        }),
        Some("eth_getBlockReceipts") => result.items().is_some(),
        Some("eth_getBlockByNumber") => {
            let Ok(height) = number(&result["number"]) else {
                return false;
            };
            number(&request["params"][0]).map_or(true, |requested| requested == height)
                && result["hash"].text().is_some()
                && result["transactions"].items().is_some()
        }
        Some("eth_call") => valid_call(result),
        Some("eth_getBalance" | "eth_getTransactionCount" | "eth_gasPrice" | "eth_estimateGas") => {
            result.text().is_some_and(|s| s.parse::<U256>().is_ok())
        }
        _ => true,
    }
}

// A batch may arrive out of order. Match every ID to the requested height
// or block hash before recording success or advancing a cursor.
fn validate_batch(requests: &[Value], reply: &mut impl RpcValue) -> Result<()> {
    let replies = reply.items_mut().context("RPC_ERROR")?;
    ensure!(requests.len() == replies.len(), "RPC_ERROR");
    replies.sort_unstable_by_key(|r| r["id"].integer());
    ensure!(
        requests
            .iter()
            .zip(replies)
            .all(|(req, res)| valid_result(req, res)),
        "RPC_ERROR"
    );
    Ok(())
}

async fn verified_exchange<T: RpcValue>(
    app: &App,
    chain: &Chain,
    endpoint: &Endpoint,
    payload: &Value,
) -> Result<T> {
    if !endpoint.verified.load(Ordering::Acquire) {
        let reply: Value = exchange(app, endpoint, &request("eth_chainId", &json!([]))).await?;
        ensure!(
            reply["id"] == 1
                && reply["error"].is_null()
                && number(&reply["result"])? == chain.evm_id,
            "WRONG_CHAIN"
        );
        endpoint.verified.store(true, Ordering::Release);
    }
    let reply = exchange(app, endpoint, payload).await?;
    validate_reply(payload, reply)
}

fn validate_reply<T: RpcValue>(payload: &Value, mut reply: T) -> Result<T> {
    if let Some(requests) = payload.as_array() {
        validate_batch(requests, &mut reply)?;
    } else if reply["error"].null() {
        if payload["method"] == "eth_getBlockByNumber" && reply["result"].null() {
            bail!(BLOCK_UNAVAILABLE);
        }
        ensure!(valid_result(payload, &reply), "RPC_ERROR");
    } else {
        ensure!(reply["id"].integer() == payload["id"].as_i64(), "RPC_ERROR");
    }
    Ok(reply)
}

async fn post_to<T: RpcValue>(
    app: &App,
    chain: &Chain,
    endpoint: Arc<Endpoint>,
    payload: &Value,
) -> Result<T> {
    ensure!(chain.runtime.running(), "NETWORK_UNAVAILABLE");
    let method = operation(payload);
    let in_flight = endpoint.health.start(method);
    let result = verified_exchange::<T>(app, chain, &endpoint, payload).await;
    let ok = result
        .as_ref()
        .is_ok_and(|v| v["error"].null() || (method == "eth_estimateGas" && reverted(v)));
    let tip = if method == "eth_blockNumber" && ok {
        result.as_ref().ok().and_then(|v| number(&v["result"]).ok())
    } else {
        None
    };
    let elapsed = in_flight.finish(ok, tip);
    super::pool::record(chain.id, ok, elapsed);
    result
}

// Compare fresh heights *after* deployment verification. Include new providers
// together so a pool can recover even when every imported endpoint is down.
pub(crate) async fn matching_reserves(
    app: &App,
    chain: &Chain,
    reserves: Vec<Arc<Endpoint>>,
) -> Vec<Arc<Endpoint>> {
    let payload = request("eth_blockNumber", &json!([]));
    let senders = chain.senders();
    let nodes = senders.iter().chain(&reserves);
    let reads = nodes.map(|node| async {
        if !node.health.available("eth_blockNumber") {
            return None;
        }
        let read = post_to::<Value>(app, chain, node.clone(), &payload);
        let reply = tokio::time::timeout(Duration::from_secs(3), read)
            .await
            .ok()?
            .ok()?;
        if !reply["error"].is_null() {
            return None;
        }
        number(&reply["result"])
            .ok()
            .filter(|height| *height >= chain.start_block)
    });
    let heights = futures_util::future::join_all(reads).await;
    reserves
        .into_iter()
        .enumerate()
        .filter_map(|(index, node)| {
            let index = index + senders.len();
            corroborated_height(&heights, index).then_some(node)
        })
        .collect()
}

/// Whether a dashboard endpoint serves this chain at the height the trusted
/// providers agree on.
pub(super) async fn follows_chain(app: &App, chain: &Chain, node: Arc<Endpoint>) -> Result<()> {
    let payload = request("eth_blockNumber", &json!([]));
    let reply = match post_to::<Value>(app, chain, node, &payload).await {
        Err(e) if e.to_string() == "WRONG_CHAIN" => return Err(e),
        reply => reply.ok().context("RPC_UNREACHABLE")?,
    };
    let height = number(&reply["result"]).ok().context("RPC_UNREACHABLE")?;
    let head = block_number(app, chain.id)
        .await
        .ok()
        .context("NETWORK_UNAVAILABLE")?;
    ensure!(head.abs_diff(height) <= 12, "RPC_HEIGHT_MISMATCH");
    Ok(())
}

fn corroborated_height(heights: &[Option<i64>], index: usize) -> bool {
    let Some(height) = heights[index] else {
        return false;
    };
    heights
        .iter()
        .enumerate()
        .any(|(i, other)| i != index && other.is_some_and(|h| h.abs_diff(height) <= 12))
}

async fn post_rpc<T: RpcValue>(app: &App, chain: i32, payload: &Value) -> Result<T> {
    let network = app.networks.get(chain)?;
    let mut result = Err(anyhow::anyhow!("NETWORK_UNAVAILABLE"));
    ensure!(network.runtime.running(), "NETWORK_UNAVAILABLE");
    for (offset, endpoint) in candidates(network, payload).into_iter().enumerate() {
        let reply = post_to::<T>(app, network, endpoint, payload).await;
        if reply.as_ref().is_ok_and(|v| v["error"].null()) {
            return reply;
        }
        if app.networks.live {
            tracing::debug!(
                chain,
                method = operation(payload),
                offset,
                "RPC request failed"
            );
        }
        if offset == 0 {
            result = reply;
        }
    }
    if let Some(ws) = network.ws.as_ref().filter(|url| {
        !app.networks.live
            && network.runtime.routing().choice(url) != Some(super::networks::Route::Off)
    }) && result.is_err()
        && (payload.is_array()
            || matches!(
                payload["method"].as_str(),
                Some(
                    "eth_getBlockByNumber"
                        | "eth_getTransactionReceipt"
                        | "eth_getBlockReceipts"
                        | "eth_blockNumber"
                        | "eth_getLogs"
                        | "eth_getTransactionByHash"
                        | "eth_getBalance"
                        | "eth_call"
                        | "eth_gasPrice"
                )
            ))
    {
        // The paired local WS transport is bound to the same Anvil deployment.
        let reply = super::pool::local_read(ws, payload).await?;
        return validate_reply(payload, reply);
    }
    result
}

#[derive(Debug, thiserror::Error)]
#[error("REVERTED")]
pub(crate) struct EstimateReverted;

fn reverted(reply: &impl RpcValue) -> bool {
    let error = &reply["error"];
    error["code"].integer() == Some(3)
        || error["message"]
            .text()
            .is_some_and(|m| m.to_ascii_lowercase().contains("revert"))
}

fn valid_call(result: &impl RpcValue) -> bool {
    // All gateway calls return one or more ABI words.
    result
        .text()
        .and_then(|s| s.strip_prefix("0x"))
        .is_some_and(|data| {
            !data.is_empty()
                && data.len().is_multiple_of(64)
                && data.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

// Start the two preferred reads together. Add a spare on a slow response,
// error or disagreement. A fresh round cannot reuse a previous vote. Each reply
// states whether its provider is trusted. Agreement needs one that is, so
// endpoints added in the dashboard cannot confirm anything among themselves.
async fn quorum(
    method: &str,
    replies: Vec<impl Future<Output = (bool, Result<Value>)>>,
) -> Result<Value> {
    let mut spare = replies.into_iter();
    let mut pending: FuturesUnordered<_> = spare.by_ref().take(2).collect();
    ensure!(pending.len() >= 2, "RPC_DISAGREEMENT");
    let mut votes = Vec::new();
    let (mut reverts, mut trusted_revert) = (0, false);
    let mut deadline = tokio::time::Instant::now() + SPARE_DELAY;
    while !pending.is_empty() {
        let next = if spare.len() == 0 {
            pending.next().await
        } else {
            tokio::time::timeout_at(deadline, pending.next())
                .await
                .unwrap_or(None)
        };
        if let Some((trusted, Ok(mut reply))) = next
            && reply["id"] == 1
        {
            if method == "eth_estimateGas" && reverted(&reply) {
                reverts += 1;
                trusted_revert |= trusted;
                if reverts >= 2 && trusted_revert {
                    return Err(EstimateReverted.into());
                }
            } else if reply["error"].is_null()
                && reply.get("result").is_some()
                && (method != "eth_call" || valid_call(&reply["result"]))
            {
                votes.push((trusted, reply["result"].take()));
                if votes.len() >= 2
                    && let Some(value) = trusted_agreement(method, &votes)
                {
                    return Ok(value);
                }
                if votes.len() == 1 && !pending.is_empty() {
                    continue;
                }
            }
        }
        if let Some(extra) = spare.next() {
            pending.push(extra);
            deadline = tokio::time::Instant::now() + SPARE_DELAY;
        }
    }
    bail!("RPC_DISAGREEMENT")
}

/// A dashboard node can confirm a trusted value but not choose it. Otherwise it
/// could push gas and fees to the edge of the tolerance, or hide a receipt that
/// one trusted node does not have yet. Only the height keeps the lower value,
/// which can delay a payment but not credit it early.
fn trusted_agreement(method: &str, votes: &[(bool, Value)]) -> Option<Value> {
    if votes.iter().all(|(trusted, _)| *trusted) {
        let values: Vec<_> = votes.iter().map(|(_, value)| value.clone()).collect();
        return agree(method, &values).ok();
    }
    votes
        .iter()
        .enumerate()
        .filter(|(_, (trusted, _))| *trusted)
        .find_map(|(index, (_, value))| {
            votes
                .iter()
                .enumerate()
                .filter(|(other, (trusted, _))| *other != index && (*trusted || !value.is_null()))
                .find_map(|(_, (trusted, other))| {
                    let agreed = agree(method, &[value.clone(), other.clone()]).ok()?;
                    Some(if *trusted || method == "eth_blockNumber" {
                        agreed
                    } else {
                        value.clone()
                    })
                })
        })
}

pub async fn rpc(app: &App, chain: i32, method: &str, params: Value) -> Result<Value> {
    let network = app.networks.get(chain)?;
    ensure!(network.runtime.running(), "NETWORK_UNAVAILABLE");
    if network.public_rpc
        && (matches!(
            method,
            "eth_call"
                | "eth_blockNumber"
                | "eth_getTransactionCount"
                | "eth_gasPrice"
                | "eth_estimateGas"
                | "eth_getBalance"
                | "eth_getTransactionReceipt"
        ) || (method == "eth_getBlockByNumber" && params == json!(["latest", false])))
    {
        let payload = request(method, &params);
        let read = || {
            quorum(
                method,
                voters(network, &payload)
                    .into_iter()
                    .map(|node| async {
                        let trusted = node.trusted();
                        (trusted, post_to(app, network, node, &payload).await)
                    })
                    .collect(),
            )
        };
        if method == "eth_call" {
            // Leave room for a fresh round inside the catalog's two-second deadline.
            if let Ok(Ok(value)) = tokio::time::timeout(Duration::from_millis(850), read()).await {
                return Ok(value);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        return read().await.inspect_err(|e| {
            if method != "eth_blockNumber" && !e.is::<EstimateReverted>() {
                tracing::warn!(chain, method, %e, "RPC quorum unavailable");
            }
        });
    }
    let mut data: Value = post_rpc(app, chain, &request(method, &params)).await?;
    if method == "eth_estimateGas" && reverted(&data) {
        return Err(EstimateReverted.into());
    }
    ensure!(data["error"].is_null(), "RPC_ERROR");
    Ok(data["result"].take())
}

// Prices, height and estimates vary between nodes. Use a lower median only
// within a bounded cluster. Exact state and receipt evidence need two votes.
pub(crate) fn agree(method: &str, values: &[Value]) -> Result<Value> {
    if matches!(
        method,
        "eth_blockNumber" | "eth_estimateGas" | "eth_gasPrice" | "eth_getBlockByNumber"
    ) {
        let mut samples: Vec<_> = values
            .iter()
            .filter_map(|v| {
                let quantity = if method == "eth_getBlockByNumber" {
                    &v["baseFeePerGas"]
                } else {
                    v
                };
                let value = quantity.as_str()?.parse::<U256>().ok()?;
                if method == "eth_gasPrice" && value.is_zero() {
                    return None;
                }
                Some((value, v))
            })
            .collect();
        samples.sort_by_key(|(n, _)| *n);
        for pair in samples.windows(2).rev() {
            let (low, high) = (pair[0].0, pair[1].0);
            let tolerance = if method == "eth_blockNumber" {
                U256::from(12)
            } else {
                low / U256::from(2)
            };
            if high - low <= tolerance {
                return Ok(pair[0].1.clone());
            }
        }
    } else {
        // Clients add different optional fields to the same receipt. Compare
        // the evidence used by settlement, fee accounting and deployment.
        let fields: &[&str] = match method {
            "eth_getTransactionReceipt" => &[
                "transactionHash",
                "blockNumber",
                "blockHash",
                "status",
                "gasUsed",
                "effectiveGasPrice",
                "l1Fee",
                "logs",
            ],
            "eth_getTransactionByHash" => &[
                "hash",
                "blockHash",
                "blockNumber",
                "to",
                "input",
                "from",
                "value",
            ],
            _ => &[],
        };
        for (index, value) in values.iter().enumerate() {
            if values[index + 1..].iter().any(|other| {
                other == value
                    || (!fields.is_empty()
                        && other.is_object()
                        && value.is_object()
                        && fields.iter().all(|&key| other[key] == value[key]))
            }) {
                return Ok(value.clone());
            }
        }
    }
    bail!("RPC_DISAGREEMENT on {method}: need two matching providers")
}

/// Re-read each transaction until two endpoints report each payment in the same block. One faulty or dishonest
/// provider can then delay a settlement, but it cannot invent one. One of the two must be an imported endpoint or
/// a bundled reserve, so dashboard access alone cannot invent one either.
///
/// A single trusted endpoint still needs a fresh read for cached payments.
pub(super) async fn corroborate(
    app: &App,
    chain: i32,
    block: &Value,
    payments: &[&Movement],
    cached: bool,
) -> Result<()> {
    let network = app.networks.get(chain)?;
    if payments.is_empty() || (!cached && network.http.len() < 2) {
        return Ok(());
    }
    let required = if network.http.len() == 1 { 1 } else { 2 };
    let deployer = field(&network.deployment, "deployer")?;
    let hashes: BTreeSet<_> = payments.iter().map(|m| m.tx).collect();
    for hash in hashes {
        let payload = request("eth_getTransactionReceipt", &json!([hash]));
        let (mut order, managed): (Vec<_>, Vec<_>) = voters(network, &payload)
            .into_iter()
            .partition(|endpoint| endpoint.trusted());
        order.extend(managed.into_iter().take(MANAGED_WITNESSES));
        let witnesses = order.into_iter().map(|endpoint| async move {
            let trusted = endpoint.trusted();
            let read = async |method: &str| -> Result<Value> {
                let payload = request(method, &json!([hash]));
                let mut reply: Value = post_to(app, network, endpoint.clone(), &payload).await?;
                ensure!(reply["error"].is_null(), "RPC_ERROR");
                Ok(reply["result"].take())
            };
            let reads = async {
                tokio::try_join!(
                    read("eth_getTransactionReceipt"),
                    read("eth_getTransactionByHash")
                )
            };
            let (receipt, tx) = if trusted {
                reads.await?
            } else {
                tokio::time::timeout(MANAGED_WITNESS_TIME, reads).await??
            };
            ensure!(
                receipt["status"] == "0x1"
                    && receipt["transactionHash"] == json!(hash)
                    && receipt["blockHash"] == *block
                    && tx["blockHash"] == *block
                    && tx["hash"] == json!(hash),
                "TX_MISMATCH"
            );
            let mut events = Vec::new();
            super::decoder::native_event(&tx, &mut events)?;
            super::decoder::token_events(deployer, &receipt["logs"], &mut events)?;
            Ok::<_, anyhow::Error>((trusted, events))
        });
        let mut needed: Vec<_> = payments
            .iter()
            .filter(|m| m.tx == hash)
            .map(|m| (*m, 0, false))
            .collect();
        let settled = |needed: &[(&Movement, i32, bool)]| {
            needed
                .iter()
                .all(|(_, votes, trusted)| *votes >= required && *trusted)
        };
        let mut reports = futures_util::stream::iter(witnesses).buffer_unordered(3);
        while let Some(report) = reports.next().await {
            let Ok((trusted, events)) = report else {
                continue;
            };
            for (movement, votes, vouched) in &mut needed {
                if events.contains(movement) {
                    *votes += 1;
                    *vouched |= trusted;
                }
            }
            if settled(&needed) {
                break;
            }
        }
        ensure!(settled(&needed), "RPC_DISAGREEMENT");
    }
    Ok(())
}

pub async fn block_number(app: &App, chain: i32) -> Result<i64> {
    let result = rpc(app, chain, "eth_blockNumber", json!([])).await?;
    let height = number(&result)?;
    ensure!(height >= 0, "RPC_ERROR");
    Ok(height)
}

// Only the scanner's block, log and block-receipt reads use this path.
// Single-transaction receipts still go through rpc() for provider agreement.
pub(super) async fn scan_rpc(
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

pub(super) fn log_filter(block: &ScanValue) -> Value {
    use alloy::sol_types::SolEvent;
    json!([{"blockHash":block["hash"], "topics":[[Transfer::SIGNATURE_HASH,Swept::SIGNATURE_HASH]]}])
}

pub(super) async fn batch_logs(
    app: &App,
    chain: i32,
    blocks: &[ScanValue],
) -> Result<Vec<ScanValue>> {
    let requests = blocks.iter().enumerate().map(|(id, block)| {
        json!({"jsonrpc":"2.0", "id":id, "method":"eth_getLogs", "params":log_filter(block)})
    }).collect();
    batch_results(app, chain, requests).await
}

pub(super) async fn blocks(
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

async fn call<C: SolCall>(app: &App, chain: i32, to: &str, call: C) -> Result<C::Return> {
    let data = rpc(
        app,
        chain,
        "eth_call",
        json!([{"to":to,"data":hex::encode_prefixed(call.abi_encode())},"latest"]),
    )
    .await?;
    let bytes = hex::decode(data.as_str().context("RPC_ERROR")?).context("RPC_ERROR")?;
    C::abi_decode_returns(&bytes).context("RPC_ERROR")
}
pub fn predict(app: &App, salt: Bytes32) -> Result<bytes::Address> {
    let deployer = field(app.networks.shared()?, "deployer")?.parse()?;
    Ok(bytes::Address(crate::contracts::receiver_address(
        deployer, salt.0,
    )))
}

pub async fn available(app: &App, chain: i32, asset: Address) -> Result<bool> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    call(app, chain, registry, availableCall { asset }).await
}

pub async fn registry_availability(
    app: &App,
    chain: i32,
    assets: Vec<Address>,
) -> Result<Vec<bool>> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    let count = assets.len();
    let flags = call(app, chain, registry, availabilityCall { assets }).await?;
    ensure!(flags.len() == count, "RPC_ERROR");
    Ok(flags)
}

// Catalog reads are shared briefly. Issuing any address always performs a fresh check.
pub async fn availability(app: &App, chain: i32, assets: Vec<Address>) -> Result<Vec<bool>> {
    use redis::AsyncCommands;
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    let query = availabilityCall { assets };
    let key = format!(
        "availability:{chain}:{registry}:{}",
        alloy::primitives::keccak256(query.abi_encode())
    );
    let mut cache = app.cache.clone();
    if let Ok(Some(bytes)) = cache.get::<_, Option<Vec<u8>>>(&key).await
        && bytes.len() == query.assets.len()
    {
        return Ok(bytes.into_iter().map(|byte| byte == 1).collect());
    }
    let flags = registry_availability(app, chain, query.assets).await?;
    let bytes: Vec<_> = flags.iter().copied().map(u8::from).collect();
    let _ = cache.set_ex::<_, _, ()>(key, bytes, 10).await;
    Ok(flags)
}

async fn send(app: &App, chain: i32, mut tx: Value) -> Result<Value> {
    // Only an unlocked local account can send this way.
    let id = rpc(app, chain, "eth_chainId", json!([])).await?;
    ensure!(
        !app.networks.live && number(&id)? == LOCAL_CHAIN_ID,
        "NETWORK_UNAVAILABLE"
    );
    if tx["gas"].is_null() {
        tx["gas"] = rpc(app, chain, "eth_estimateGas", json!([tx])).await?;
    }
    // A sweep can deploy the receiver between estimation and inclusion.
    if tx["data"].is_null() {
        let estimate: U256 = field(&tx, "gas")?.parse()?;
        tx["gas"] = json!(estimate.max(U256::from(30_000)));
    }
    let hash = rpc(app, chain, "eth_sendTransaction", json!([tx])).await?;
    for _ in 0..20 {
        let receipt = rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
        if !receipt.is_null() {
            ensure!(receipt["status"] == "0x1", "REVERTED");
            return Ok(json!({"tx":hash,"gas":receipt["gasUsed"]}));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("RECEIPT_PENDING")
}
pub async fn check_destinations(app: &App, chain: i32) -> Result<()> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, SelectExt};
    use storage::entity::receivers;
    // Before first deployment an issued receiver has no code for the registry to inspect.
    let wallets = wallets(app, chain).await?;
    ensure!(
        !wallets.is_empty()
            && !receivers::Entity::find()
                .filter(receivers::Column::Address.is_in(wallets.into_iter().map(bytes::Address)))
                .exists(&app.db)
                .await?,
        "INVALID_DESTINATION"
    );
    Ok(())
}

pub async fn wallets(app: &App, chain: i32) -> Result<Vec<Address>> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    call(app, chain, registry, walletsCall {}).await
}

pub async fn destinations(app: &App, chain: i32) -> Result<Value> {
    Ok(Value::Array(
        wallets(app, chain)
            .await?
            .into_iter()
            .map(|wallet| json!(wallet.to_checksum(None)))
            .collect(),
    ))
}

pub async fn require_allowed_asset(app: &App, chain: i32, token: Address) -> Result<()> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    ensure!(
        call(app, chain, registry, allowedAssetsCall { token }).await?,
        "ASSET_NOT_ALLOWED"
    );
    Ok(())
}

pub async fn token_decimals(app: &App, chain: i32, token: Address, ticker: &str) -> Result<i32> {
    let to = token.to_string();
    ensure!(
        call(app, chain, &to, symbolCall {})
            .await?
            .eq_ignore_ascii_case(ticker),
        "SYMBOL_MISMATCH"
    );
    let decimals = call(app, chain, &to, decimalsCall {}).await?;
    ensure!(decimals <= 36, "INVALID_DECIMALS");
    Ok(decimals.into())
}
pub async fn simulate(app: &App, application_id: &str, d: &Value) -> Result<Value> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    use storage::entity::{assets, orders, quotes};
    ensure!(!app.networks.live, "NOT_FOUND");
    let (quote, asset) = quotes::Entity::find_by_id(field(d, "id")?)
        .inner_join(orders::Entity)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .find_also_related(assets::Entity)
        .one(&app.db)
        .await?
        .context("NOT_FOUND")?;
    let asset = asset.context("NOT_FOUND")?;
    let amount = rates::decimal(field(d, "amount")?, false)?;
    let decimals = asset.decimals as usize;
    ensure!(
        amount
            .split_once('.')
            .is_none_or(|(_, frac)| frac.len() <= decimals),
        "INVALID_PRECISION"
    );
    let units: U256 = alloy::primitives::utils::parse_units(amount, decimals as u8)?.into();
    let to = quote.address.0;
    let token = asset.contract.0;
    let mut tx = if token == Address::ZERO {
        json!({"to":to,"value":units})
    } else {
        json!({"to":token,"data":hex::encode_prefixed(transferCall{to,amount:units}.abi_encode())})
    };
    tx["from"] = app.networks.get(asset.chain)?.deployment["payer"].clone();
    send(app, asset.chain, tx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fast_quorum(
        method: &str,
        replies: Vec<impl Future<Output = Result<Value>>>,
    ) -> Result<Value> {
        let trusted = replies.into_iter().map(|read| async { (true, read.await) });
        quorum(method, trusted.collect()).await
    }

    #[tokio::test]
    async fn dashboard_nodes_cannot_agree_without_a_trusted_provider() {
        let reads = |votes: &[(bool, u64)]| {
            votes
                .iter()
                .map(|(trusted, value)| {
                    let reply = json!({"id":1, "result":format!("0x{value:x}")});
                    std::future::ready((*trusted, Ok(reply)))
                })
                .collect::<Vec<_>>()
        };
        for method in ["eth_getBalance", "eth_blockNumber", "eth_gasPrice"] {
            let colluding = [(true, 100), (false, 900), (false, 900)];
            assert!(quorum(method, reads(&colluding)).await.is_err());
            assert!(quorum(method, reads(&colluding[1..])).await.is_err());
            let honest = [(false, 900), (true, 100), (false, 900), (false, 100)];
            assert_eq!(quorum(method, reads(&honest)).await.unwrap(), "0x64");
        }
        let revert = || (false, Ok(json!({"id":1, "error":{"code":3}})));
        let untrusted = [revert(), revert()].map(std::future::ready);
        let error = quorum("eth_estimateGas", untrusted.into())
            .await
            .unwrap_err();
        assert!(!error.is::<EstimateReverted>());
    }

    #[test]
    fn a_dashboard_node_cannot_choose_the_agreed_value() {
        let pair = |trusted: Value, managed: Value| [(false, managed), (true, trusted)];
        for method in ["eth_estimateGas", "eth_gasPrice"] {
            for managed in ["0x43", "0x64", "0x96"] {
                let votes = pair(json!("0x64"), json!(managed));
                assert_eq!(trusted_agreement(method, &votes), Some(json!("0x64")));
            }
        }
        let block = |fee: &str| json!({"baseFeePerGas":fee});
        assert_eq!(
            trusted_agreement("eth_getBlockByNumber", &pair(block("0x64"), block("0x43"))),
            Some(block("0x64"))
        );
        assert_eq!(
            trusted_agreement("eth_blockNumber", &pair(json!("0x64"), json!("0x60"))),
            Some(json!("0x60"))
        );
        // One lagging provider and a dashboard node cannot hide a receipt.
        let receipt = "eth_getTransactionReceipt";
        assert_eq!(
            trusted_agreement(receipt, &pair(Value::Null, Value::Null)),
            None
        );
        let missing = [
            (true, Value::Null),
            (false, Value::Null),
            (true, Value::Null),
        ];
        assert_eq!(trusted_agreement(receipt, &missing), Some(Value::Null));
    }

    #[tokio::test]
    async fn contract_reads_require_two_valid_replies_in_one_round() {
        let word = format!("0x{:064x}", 1);
        let reply = json!({"id":1, "result":word});
        let other = json!({"id":1, "result":format!("0x{:064x}", 2)});
        for invalid in [
            json!({"id":2, "result":word}),
            json!({"id":1, "error":{"code":-32000}}),
            json!({"id":1, "result":null}),
            json!({"id":1, "result":"0x"}),
            other,
        ] {
            let replies = [reply.clone(), invalid].map(|v| std::future::ready(Ok(v)));
            let failure = fast_quorum("eth_call", replies.into()).await;
            assert_eq!(
                crate::response(failure).status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
        }

        let reads = [Some(reply.clone()), None, Some(reply)].map(|value| async move {
            match value {
                Some(v) => Ok(v),
                None => std::future::pending().await,
            }
        });
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            fast_quorum("eth_call", reads.into()),
        )
        .await;
        assert_eq!(result.unwrap().unwrap(), word);
    }

    #[tokio::test]
    async fn height_uses_a_spare_only_when_needed() {
        let reads = [100, 102, 999].map(|height| async move {
            assert_ne!(height, 999, "spare was queried after agreement");
            Ok(json!({"id":1,"result":format!("0x{height:x}")}))
        });
        assert_eq!(
            fast_quorum("eth_blockNumber", reads.into()).await.unwrap(),
            "0x64"
        );
        let reads = [100, 500, 103]
            .map(|height| std::future::ready(Ok(json!({"id":1,"result":format!("0x{height:x}")}))));
        assert_eq!(
            fast_quorum("eth_blockNumber", reads.into()).await.unwrap(),
            "0x64"
        );
    }

    #[test]
    fn reserve_admission_needs_a_distinct_fresh_height() {
        let heights = [None, None, Some(100), Some(112), Some(200)];
        assert!(!corroborated_height(&heights, 0));
        assert!(corroborated_height(&heights, 2));
        assert!(corroborated_height(&heights, 3));
        assert!(!corroborated_height(&heights, 4));
    }

    #[tokio::test]
    async fn bsc_price_disagreement_uses_fresh_reserves() {
        let reads = |prices: &[u64]| {
            prices
                .iter()
                .map(|price| {
                    std::future::ready(Ok(json!({"id":1, "result":format!("0x{price:x}")})))
                })
                .collect()
        };
        let prices = [1, 50_000_000, 100_000_000, 50_000_000];
        assert!(
            fast_quorum("eth_gasPrice", reads(&prices[..3]))
                .await
                .is_err()
        );
        assert!(fast_quorum("eth_gasPrice", reads(&[0, 0])).await.is_err());
        assert_eq!(
            fast_quorum("eth_gasPrice", reads(&prices)).await.unwrap(),
            "0x2faf080"
        );
        assert!(
            fast_quorum("eth_getBalance", reads(&[100, 101, 102]))
                .await
                .is_err()
        );
        assert_eq!(
            fast_quorum("eth_getBalance", reads(&[100, 101, 102, 100]))
                .await
                .unwrap(),
            "0x64"
        );
    }

    #[tokio::test]
    async fn estimate_reverts_still_need_two_votes() {
        let revert = json!({"id":1, "error":{"code":3}});
        let ok = json!({"id":1, "result":"0x1234"});
        let replies =
            [revert.clone(), ok.clone(), revert.clone()].map(|v| std::future::ready(Ok(v)));
        let error = fast_quorum("eth_estimateGas", replies.into())
            .await
            .unwrap_err();
        assert!(error.is::<EstimateReverted>());
        let replies = [revert, ok.clone(), ok].map(|v| std::future::ready(Ok(v)));
        assert_eq!(
            fast_quorum("eth_estimateGas", replies.into())
                .await
                .unwrap(),
            "0x1234"
        );
    }

    #[test]
    fn public_rpc_needs_correlated_evidence() -> Result<()> {
        assert!(agree("eth_call", &[json!("0x01")]).is_err());
        assert!(agree("eth_getCode", &[json!("0x01"), json!("0x02")]).is_err());
        assert_eq!(
            agree(
                "eth_getTransactionCount",
                &[json!("0x3"), json!("0x123"), json!("0x3")]
            )?,
            "0x3"
        );
        assert_eq!(
            agree(
                "eth_gasPrice",
                &[json!("0x1"), json!("0x100"), json!("0x102")]
            )?,
            "0x100"
        );
        assert!(agree("eth_blockNumber", &[json!("0x20"), json!("0x90")]).is_err());
        let receipt = json!({"transactionHash":"0x01","status":"0x1","logs":[]});
        let mut other = receipt.clone();
        other["extra"] = json!(true);
        assert_eq!(
            agree(
                "eth_getTransactionReceipt",
                &[receipt.clone(), other.clone()]
            )?,
            receipt
        );
        other["status"] = json!("0x0");
        assert!(agree("eth_getTransactionReceipt", &[receipt, other]).is_err());
        Ok(())
    }

    #[test]
    fn scan_replies_reject_ambiguous_or_malformed_evidence() {
        for input in [
            r#"{"id":1,"id":2,"result":[]}"#,
            r#"{"id":1,"result":[],"result":null}"#,
            r#"[{"id":1,"result":[{"status":"0x1","st\u0061tus":"0x0"}]}]"#,
            r#"{"id":1,"result":[]} trailing"#,
        ] {
            assert!(ScanValue::parse(input.as_bytes()).is_err());
        }
        let request = request("eth_getBlockReceipts", &json!(["0x7"]));
        for input in [
            r#"{"id":"1","result":[]}"#,
            r#"{"id":1.5,"result":[]}"#,
            r#"{"id":1}"#,
            r#"{"id":1,"result":{}}"#,
        ] {
            let reply = ScanValue::parse(input.as_bytes()).unwrap();
            assert!(validate_reply(&request, reply).is_err());
        }
    }

    fn scan_batch(requests: &[Value], response: &Value) -> Result<ScanValue> {
        let mut reply = ScanValue::parse(&serde_json::to_vec(response)?)?;
        validate_batch(requests, &mut reply)?;
        Ok(reply)
    }

    #[test]
    fn block_batch_requires_one_success_per_height_in_any_order() {
        let requests = [7,8].map(|id| json!({"id":id, "method":"eth_getBlockByNumber", "params":[format!("0x{id:x}"),true]}));
        let first = json!({"id": 7, "result": {"number": "0x7","hash":"0xa","transactions":[]}});
        let last = json!({"id": 8, "result": {"number": "0x8","hash":"0xb","transactions":[]}});
        let response = scan_batch(&requests, &json!([last, first])).unwrap();
        assert_eq!(response[0]["result"]["hash"], "0xa");
        assert_eq!(response[1]["result"]["hash"], "0xb");
        for invalid in [
            json!([first]),
            json!([first, first]),
            json!([first, {"id": 8, "error": {}}]),
            json!([first, {"id": 8, "result": null}]),
            json!([first, {"id": 8, "result":first["result"]}]),
        ] {
            assert!(scan_batch(&requests, &invalid).is_err());
        }
    }

    #[test]
    fn log_batch_matches_each_block_hash() {
        let requests = [json!({"id":0,"method":"eth_getLogs","params":[{"blockHash":"0xa"}]})];
        for invalid in [
            json!([]),
            json!([{"id":0,"result":null}]),
            json!([{"id":0,"result":[{"blockHash":"0xb"}]}]),
            json!([{"id":0,"result":[{"blockHash":"0xa","removed":true}]}]),
        ] {
            assert!(scan_batch(&requests, &invalid).is_err());
        }
        scan_batch(&requests, &json!([{"id":0,"result":[]}])).unwrap();
    }
}
