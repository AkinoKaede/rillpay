use super::RpcValue;
use crate::{
    App,
    blockchain::{
        decoder::number,
        networks::{Chain, Endpoint, LOCAL_CHAIN_ID},
        pool,
        providers::{candidates, operation},
    },
    field,
    shared::bounded_bytes,
};
use alloy::primitives::U256;
use anyhow::{Context, Result, bail, ensure};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

pub(in crate::blockchain) const BLOCK_UNAVAILABLE: &str = "BLOCK_UNAVAILABLE";

/// Largest reply a node may send. Full blocks on busy networks exceed 8 MiB in a batch.
const MAX_REPLY: usize = 32 * 1024 * 1024;
/// Dashboard nodes only serve single reads, never blocks with transactions or log ranges.
const MAX_MANAGED_REPLY: usize = 4 * 1024 * 1024;

pub(super) fn request(method: &str, params: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
}

pub(super) fn reverted(reply: &impl RpcValue) -> bool {
    let error = &reply["error"];
    error["code"].integer() == Some(3)
        || error["message"]
            .text()
            .is_some_and(|m| m.to_ascii_lowercase().contains("revert"))
}

pub(super) fn valid_call(result: &impl RpcValue) -> bool {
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

pub(super) async fn post_to<T: RpcValue>(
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
    let outcome = match &result {
        Ok(_) if ok => "ok",
        Ok(_) => "rpc_error",
        Err(err) => crate::observability::classify_rpc_error(err),
    };
    crate::observability::record_rpc_request(chain.id, method, outcome, elapsed);
    pool::record(app, chain.id, ok, elapsed);
    result
}

pub(super) async fn post_rpc<T: RpcValue>(app: &App, chain: i32, payload: &Value) -> Result<T> {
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
            && network.runtime.routing().choice(url) != Some(crate::networks::Route::Off)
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
        let reply = pool::local_read(ws, payload).await?;
        return validate_reply(payload, reply);
    }
    result
}

/// Send an unlocked transaction on a local Anvil network and wait briefly for its receipt.
pub(crate) async fn send_local_tx(app: &App, chain: i32, mut tx: Value) -> Result<Value> {
    let id = super::rpc(app, chain, "eth_chainId", json!([])).await?;
    ensure!(
        !app.networks.live && number(&id)? == LOCAL_CHAIN_ID,
        "NETWORK_UNAVAILABLE"
    );
    if tx["gas"].is_null() {
        tx["gas"] = super::rpc(app, chain, "eth_estimateGas", json!([tx])).await?;
    }
    // A sweep can deploy the receiver between estimation and inclusion.
    if tx["data"].is_null() {
        let estimate: U256 = field(&tx, "gas")?.parse()?;
        tx["gas"] = json!(estimate.max(U256::from(30_000)));
    }
    let hash = super::rpc(app, chain, "eth_sendTransaction", json!([tx])).await?;
    for _ in 0..20 {
        let receipt = super::rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
        if !receipt.is_null() {
            ensure!(receipt["status"] == "0x1", "REVERTED");
            return Ok(json!({"tx":hash,"gas":receipt["gasUsed"]}));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("RECEIPT_PENDING")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonic_rs::Value as ScanValue;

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
        let requests = [7, 8].map(|id| {
            json!({"id":id, "method":"eth_getBlockByNumber", "params":[format!("0x{id:x}"),true]})
        });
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
