use super::{
    decoder::Movement,
    networks::{Chain, Endpoint, LOCAL_CHAIN_ID},
};
use crate::{App, bounded_json, field, rates, storage};
use alloy::{
    primitives::{Address, U256, hex},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::atomic::Ordering, time::Duration};
use storage::bytes::{self, Bytes32};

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

fn request(method: &str, params: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
}

// Endpoint URLs can contain API keys, so transport errors are stripped of them.
async fn exchange(app: &App, endpoint: &Endpoint, payload: &Value) -> Result<Value> {
    let response = app
        .http
        .post(endpoint.url.clone())
        .json(payload)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    bounded_json(response, MAX_REPLY).await
}

/// Send one payload to one endpoint, after it has proved which chain it serves.
async fn post_to(app: &App, chain: &Chain, endpoint: &Endpoint, payload: &Value) -> Result<Value> {
    if !endpoint.verified.load(Ordering::Acquire) {
        let reply = exchange(app, endpoint, &request("eth_chainId", &json!([]))).await?;
        ensure!(
            super::decoder::number(&reply["result"])? == chain.evm_id,
            "WRONG_CHAIN"
        );
        endpoint.verified.store(true, Ordering::Release);
    }
    let start = std::time::Instant::now();
    let result = exchange(app, endpoint, payload).await;
    let ok = result.as_ref().is_ok_and(|v| v["error"].is_null());
    super::pool::record(chain.id, ok, start.elapsed());
    result
}

async fn post_rpc(app: &App, chain: i32, payload: &Value) -> Result<Value> {
    let network = app.networks.get(chain)?;
    let mut result = Err(anyhow::anyhow!("NETWORK_UNAVAILABLE"));
    // A public node can support range queries yet reject every blockHash filter.
    // Prefer the last working log provider, preserving operator order elsewhere.
    let logs = network.public_rpc && payload["method"] == "eth_getLogs";
    let first = if logs {
        network.log_provider.load(Ordering::Relaxed)
    } else {
        0
    };
    for offset in 0..network.http.len() {
        let index = (first + offset) % network.http.len();
        let endpoint = &network.http[index];
        let reply = post_to(app, network, endpoint, payload).await;
        if reply
            .as_ref()
            .is_ok_and(|v| v["error"].is_null() && (!logs || v["result"].is_array()))
        {
            if logs && offset > 0 {
                network.log_provider.store(index, Ordering::Relaxed);
            }
            return reply;
        }
        if app.networks.live {
            let error = match &reply {
                Ok(v) => v["error"]["message"].to_string(),
                Err(e) => e.to_string(),
            };
            tracing::debug!(chain, endpoint = index, error, "RPC request failed");
        }
        if offset == 0 {
            result = reply;
        }
    }
    if let Some(ws) = network.ws.as_ref().filter(|_| !app.networks.live)
        && result.is_err()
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
        return super::pool::local_read(ws, payload).await;
    }
    result
}

#[derive(Debug, thiserror::Error)]
#[error("REVERTED")]
pub(crate) struct EstimateReverted;

fn reverted(reply: &Value) -> bool {
    let error = &reply["error"];
    error["code"] == 3
        || error["message"]
            .as_str()
            .is_some_and(|m| m.to_ascii_lowercase().contains("revert"))
}

// Each round reads once per provider. A retry starts with an empty vote set,
// so a single healthy provider cannot confirm its own earlier reply.
async fn call_quorum(
    replies: impl IntoIterator<Item = impl Future<Output = Result<Value>>>,
) -> Result<Value> {
    let mut pending: FuturesUnordered<_> = replies.into_iter().collect();
    let mut votes = Vec::new();
    while let Some(reply) = pending.next().await {
        let Ok(mut reply) = reply else { continue };
        if reply["id"] != 1 || !reply["error"].is_null() {
            continue;
        }
        let result = reply["result"].take();
        let Some(data) = result.as_str().and_then(|s| s.strip_prefix("0x")) else {
            continue;
        };
        // All gateway calls return one or more ABI words.
        if data.is_empty()
            || !data.len().is_multiple_of(64)
            || !data.bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        if votes.contains(&result) {
            return Ok(result);
        }
        votes.push(result);
    }
    bail!("RPC_DISAGREEMENT")
}

pub async fn rpc(app: &App, chain: i32, method: &str, params: Value) -> Result<Value> {
    let network = app.networks.get(chain)?;
    if network.public_rpc && method == "eth_call" {
        let payload = request(method, &params);
        let read = || {
            call_quorum(
                network
                    .http
                    .iter()
                    .map(|node| post_to(app, network, node, &payload)),
            )
        };
        // Leave room for a fresh round inside the catalog's two-second deadline.
        if let Ok(Ok(value)) = tokio::time::timeout(Duration::from_millis(850), read()).await {
            return Ok(value);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        return read()
            .await
            .inspect_err(|e| tracing::warn!(chain, method, %e, "RPC quorum unavailable"));
    }
    if network.public_rpc
        && (matches!(
            method,
            "eth_getTransactionCount"
                | "eth_gasPrice"
                | "eth_estimateGas"
                | "eth_getBalance"
                | "eth_getTransactionReceipt"
                | "eth_blockNumber"
        ) || (method == "eth_getBlockByNumber" && params == json!(["latest", false])))
    {
        let payload = request(method, &params);
        let replies = futures_util::future::join_all(
            network
                .http
                .iter()
                .map(|node| post_to(app, network, node, &payload)),
        )
        .await;
        if method == "eth_estimateGas"
            && replies
                .iter()
                .flatten()
                .filter(|reply| reverted(reply))
                .count()
                >= 2
        {
            return Err(EstimateReverted.into());
        }
        let values = replies
            .into_iter()
            .filter_map(Result::ok)
            .filter(|v| v["error"].is_null())
            .filter_map(|mut v| v.get_mut("result").map(Value::take))
            .collect();
        return agree(method, values)
            .inspect_err(|e| tracing::warn!(chain, method, %e, "RPC quorum unavailable"))
            .context("RPC_DISAGREEMENT");
    }
    let mut data = post_rpc(app, chain, &request(method, &params)).await?;
    if method == "eth_estimateGas" && reverted(&data) {
        return Err(EstimateReverted.into());
    }
    ensure!(data["error"].is_null(), "RPC_ERROR");
    Ok(data["result"].take())
}

// Prices, height and estimates vary between nodes. Use a lower median only
// within a bounded cluster. Exact state and receipt evidence need two votes.
pub(crate) fn agree(method: &str, values: Vec<Value>) -> Result<Value> {
    if matches!(
        method,
        "eth_blockNumber" | "eth_estimateGas" | "eth_gasPrice" | "eth_getBlockByNumber"
    ) {
        let mut samples: Vec<_> = values
            .into_iter()
            .filter_map(|v| {
                let quantity = if method == "eth_getBlockByNumber" {
                    &v["baseFeePerGas"]
                } else {
                    &v
                };
                let value = quantity.as_str()?.parse::<U256>().ok()?;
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

/// Re-read the transactions behind these payments from every endpoint, and require
/// two of them to report each payment in the same block. One faulty or dishonest
/// provider can then delay a settlement, but it cannot invent one.
///
/// A network with a single endpoint has nothing to compare with and trusts it.
pub(super) async fn corroborate(
    app: &App,
    chain: i32,
    block: &Value,
    payments: &[&Movement],
) -> Result<()> {
    let network = app.networks.get(chain)?;
    if network.http.len() < 2 || payments.is_empty() {
        return Ok(());
    }
    let deployer = field(&network.deployment, "deployer")?;
    let hashes: BTreeSet<_> = payments.iter().map(|m| m.tx).collect();
    for hash in hashes {
        let witnesses = network.http.iter().map(|endpoint| async move {
            let read = async |method: &str| -> Result<Value> {
                let payload = request(method, &json!([hash]));
                let mut reply = post_to(app, network, endpoint, &payload).await?;
                ensure!(reply["error"].is_null(), "RPC_ERROR");
                Ok(reply["result"].take())
            };
            let (receipt, tx) = tokio::try_join!(
                read("eth_getTransactionReceipt"),
                read("eth_getTransactionByHash")
            )?;
            ensure!(
                receipt["status"] == "0x1"
                    && receipt["blockHash"] == *block
                    && tx["blockHash"] == *block
                    && tx["hash"] == json!(hash),
                "TX_MISMATCH"
            );
            let mut events = Vec::new();
            super::decoder::native_event(&tx, &mut events)?;
            super::decoder::token_events(deployer, &receipt["logs"], &mut events)?;
            Ok::<_, anyhow::Error>(events)
        });
        let reports: Vec<_> = futures_util::future::join_all(witnesses)
            .await
            .into_iter()
            .filter_map(Result::ok)
            .collect();
        for payment in payments.iter().filter(|m| m.tx == hash) {
            let agreed = reports
                .iter()
                .filter(|events| events.contains(payment))
                .count();
            ensure!(agreed >= 2, "RPC_DISAGREEMENT");
        }
    }
    Ok(())
}

pub async fn block_number(app: &App, chain: i32) -> Result<i64> {
    let result = rpc(app, chain, "eth_blockNumber", json!([])).await?;
    let height = super::decoder::number(&result)?;
    ensure!(height >= 0, "RPC_ERROR");
    Ok(height)
}

fn ordered_blocks(response: Value, first: i64, last: i64) -> Result<Vec<Value>> {
    let Value::Array(mut replies) = response else {
        bail!("RPC_ERROR");
    };
    ensure!(replies.len() as i64 == last - first + 1, "RPC_ERROR");
    replies.sort_unstable_by_key(|r| r["id"].as_i64());
    for (height, reply) in (first..=last).zip(&mut replies) {
        ensure!(
            reply["id"] == height && reply["error"].is_null(),
            "RPC_ERROR"
        );
        *reply = reply["result"].take();
        ensure!(reply.is_object(), "RPC_ERROR");
    }
    Ok(replies)
}

pub(super) async fn blocks(app: &App, chain: i32, first: i64, head: i64) -> Result<Vec<Value>> {
    // Hosted nodes limit both the calls in a batch and the size of its reply.
    let batch_size = if app.networks.live { 16 } else { 128 };
    let mut last = head.min(first.saturating_add(batch_size - 1));
    while last > first {
        let requests = (first..=last)
            .map(|height| {
                json!({
                    "jsonrpc": "2.0", "id": height, "method": "eth_getBlockByNumber",
                    "params": [format!("0x{height:x}"), true]
                })
            })
            .collect();
        let response = post_rpc(app, chain, &Value::Array(requests)).await;
        match response.and_then(|data| ordered_blocks(data, first, last)) {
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
    let params = json!([format!("0x{first:x}"), true]);
    let block = rpc(app, chain, "eth_getBlockByNumber", params).await?;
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
        !app.networks.live && super::decoder::number(&id)? == LOCAL_CHAIN_ID,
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
            let failure = call_quorum(replies).await;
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
        let result = tokio::time::timeout(Duration::from_secs(1), call_quorum(reads)).await;
        assert_eq!(result.unwrap().unwrap(), word);
    }

    #[test]
    fn public_rpc_needs_correlated_evidence() -> Result<()> {
        assert!(agree("eth_call", vec![json!("0x01")]).is_err());
        assert!(agree("eth_getCode", vec![json!("0x01"), json!("0x02")]).is_err());
        assert_eq!(
            agree(
                "eth_getTransactionCount",
                vec![json!("0x3"), json!("0x123"), json!("0x3")]
            )?,
            "0x3"
        );
        assert_eq!(
            agree(
                "eth_gasPrice",
                vec![json!("0x1"), json!("0x100"), json!("0x102")]
            )?,
            "0x100"
        );
        assert!(agree("eth_blockNumber", vec![json!("0x20"), json!("0x90")]).is_err());
        let receipt = json!({"transactionHash":"0x01","status":"0x1","logs":[]});
        let mut other = receipt.clone();
        other["extra"] = json!(true);
        assert_eq!(
            agree(
                "eth_getTransactionReceipt",
                vec![receipt.clone(), other.clone()]
            )?,
            receipt
        );
        other["status"] = json!("0x0");
        assert!(agree("eth_getTransactionReceipt", vec![receipt, other]).is_err());
        Ok(())
    }

    #[test]
    fn block_batch_requires_one_success_per_height_in_any_order() {
        let first = json!({"id": 7, "result": {"number": "0x7"}});
        let last = json!({"id": 8, "result": {"number": "0x8"}});
        let blocks = ordered_blocks(json!([last, first]), 7, 8).unwrap();
        assert_eq!(
            blocks,
            vec![first["result"].clone(), last["result"].clone()]
        );
        assert!(ordered_blocks(json!([first]), 7, 8).is_err());
        assert!(ordered_blocks(json!([first, first]), 7, 8).is_err());
        assert!(ordered_blocks(json!([first, {"id": 8, "error": {}}]), 7, 8).is_err());
        assert!(ordered_blocks(json!([first, {"id": 8, "result": null}]), 7, 8).is_err());
    }
}
