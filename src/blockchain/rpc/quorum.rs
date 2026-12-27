use super::{
    block_number,
    client::{post_rpc, post_to, request, reverted, valid_call},
};
use crate::{
    App,
    blockchain::{
        decoder::{Movement, native_event, number, token_events},
        networks::{Chain, Endpoint},
        providers::{SPARE_DELAY, voters},
    },
    field,
};
use alloy::primitives::U256;
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

/// Limits on how long dashboard nodes can hold up the check of one payment.
const MANAGED_WITNESSES: usize = 3;
const MANAGED_WITNESS_TIME: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
#[error("REVERTED")]
pub(crate) struct EstimateReverted;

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
pub(crate) async fn follows_chain(app: &App, chain: &Chain, node: Arc<Endpoint>) -> Result<()> {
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
            if !e.is::<EstimateReverted>() {
                crate::observability::record_rpc_quorum_failure(chain, method);
                if method != "eth_blockNumber" {
                    tracing::warn!(chain, method, %e, "RPC quorum unavailable");
                }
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
pub(in crate::blockchain) async fn corroborate(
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
            native_event(&tx, &mut events)?;
            token_events(deployer, &receipt["logs"], &mut events)?;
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
        if !settled(&needed) {
            crate::observability::record_rpc_quorum_failure(chain, "corroborate");
            bail!("RPC_DISAGREEMENT");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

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
}
