use crate::{
    App,
    blockchain::decoder::number,
    bounded_json, field,
    storage::entity::{rpc_networks as chains, rpc_nodes as nodes},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt, stream};
use nodes::Column as N;
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait,
    sea_query::{LockBehavior, LockType},
};
use serde_json::{Value, json};
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpStream, lookup_host},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest},
};
use url::Url;

pub(super) fn normalize(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("INVALID_RPC_URL")?;
    ensure!(
        raw.len() <= 512
            && matches!(url.scheme(), "https" | "wss")
            && url.domain().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port().is_none()
            && url.path().split('/').all(|s| s.len() < 25
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
        "INVALID_RPC_URL"
    );
    Ok(url)
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 192 && matches!(b, 0 | 88))
                && !(a == 198 && matches!(b, 18 | 19))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
async fn exchange(ws: &mut Socket, payload: &Value) -> Result<Value> {
    ws.send(Message::text(payload.to_string())).await?;
    while let Some(frame) = ws.next().await {
        if let Message::Text(text) = frame? {
            ensure!(text.len() <= 8 * 1024 * 1024, "RESPONSE_TOO_LARGE");
            let response: Value = serde_json::from_str(&text)?;
            if payload.is_array() || response["id"] == payload["id"] {
                return Ok(response);
            }
        }
    }
    bail!("RPC_CLOSED")
}
pub async fn local_read(url: &Url, payload: &Value) -> Result<Value> {
    timeout(Duration::from_secs(5), async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
        exchange(&mut ws, payload).await
    })
    .await?
}

enum Client {
    Http(reqwest::Client, Url),
    Ws(Box<Socket>),
}
impl Client {
    async fn connect(app: &App, node: &nodes::Model) -> Result<Self> {
        let raw = node.url.clone();
        let url = normalize(&raw)?;
        let host = url.domain().context("INVALID_RPC_URL")?;
        // Pin the validated peer for TLS as well as HTTP. Never follow redirects.
        let peer = lookup_host((host, 443))
            .await?
            .find(|s| public(s.ip()))
            .context("NO_PUBLIC_ADDRESS")?;
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(data) = node.credential.clone() {
            let mut value =
                reqwest::header::HeaderValue::from_str(&super::open(&app.rpc_key, &raw, data)?)?;
            value.set_sensitive(true);
            headers.insert("x-api-key", value);
        }
        if url.scheme() == "https" {
            let client = reqwest::Client::builder()
                .no_proxy()
                .resolve(host, peer)
                .default_headers(headers)
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            Ok(Self::Http(client, url))
        } else {
            let stream = TcpStream::connect(peer).await?;
            let mut request = url.as_str().into_client_request()?;
            request.headers_mut().extend(headers);
            let (ws, _) = tokio_tungstenite::client_async_tls(request, stream).await?;
            Ok(Self::Ws(Box::new(ws)))
        }
    }
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let request = json!({"id":1,"jsonrpc":"2.0","method":method,"params":params});
        let mut reply = match self {
            Self::Http(client, url) => {
                let result = client.post(url.clone()).json(&request).send().await?;
                if result.status() == 429 {
                    let seconds = result
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse::<u32>().ok())
                        .unwrap_or(60);
                    bail!("RATE_LIMITED:{}", seconds.clamp(15, 86400))
                }
                bounded_json(result.error_for_status()?, 2 * 1024 * 1024).await?
            }
            Self::Ws(ws) => exchange(ws, &request).await?,
        };
        ensure!(
            reply["id"] == 1 && reply.get("result").is_some() && reply["error"].is_null(),
            "RPC_ERROR"
        );
        Ok(reply["result"].take())
    }

    async fn identity(&mut self, id: i32) -> Result<()> {
        ensure!(
            number(&self.call("eth_chainId", json!([])).await?)? == i64::from(id),
            "WRONG_CHAIN"
        );
        Ok(())
    }
}

async fn probe(app: &App, node: &nodes::Model) -> Result<(i64, Vec<&'static str>)> {
    let mut client = Client::connect(app, node).await?;
    client.identity(node.chain).await?;
    let block = client
        .call("eth_getBlockByNumber", json!(["latest", false]))
        .await?;
    let height = number(&block["number"])?;
    ensure!(
        height > 0
            && Utc::now()
                .timestamp()
                .abs_diff(number(&block["timestamp"])?)
                <= 180,
        "STALE_HEAD"
    );
    let mut capabilities = vec!["blocks"];
    if matches!(client, Client::Ws(_)) {
        ensure!(
            client
                .call("eth_subscribe", json!(["newHeads"]))
                .await?
                .is_string(),
            "NO_SUBSCRIPTION"
        );
        capabilities.push("subscribe");
    } else {
        if let Some(hash) = block["transactions"][0].as_str() {
            let receipt = client
                .call("eth_getTransactionReceipt", json!([hash]))
                .await?;
            if receipt["transactionHash"] == hash && receipt["blockHash"] == block["hash"] {
                capabilities.push("receipts");
            }
        }
        let logs = client
            .call(
                "eth_getLogs",
                json!([{"blockHash":block["hash"],"address":alloy::primitives::Address::ZERO}]),
            )
            .await;
        if logs.is_ok_and(|v| v.is_array()) {
            capabilities.push("logs");
        }
    }
    Ok((height, capabilities))
}
async fn check(app: &App, node: nodes::Model) -> Result<()> {
    let start = Instant::now();
    let result = timeout(Duration::from_secs(5), probe(app, &node))
        .await
        .context("TIMEOUT")
        .and_then(|r| r);
    let elapsed = start.elapsed().as_millis() as i32;
    let fails: i32 = node.failures;
    let (height, caps, error, delay) = match result {
        Ok((height, caps)) => (Some(height), caps, None, 60),
        Err(e) => {
            let msg = e.to_string();
            let retry = msg
                .strip_prefix("RATE_LIMITED:")
                .and_then(|n| n.parse::<i32>().ok())
                .unwrap_or(0);
            let reason = match msg.as_str() {
                "TIMEOUT" | "WRONG_CHAIN" | "STALE_HEAD" | "NO_PUBLIC_ADDRESS"
                | "NO_SUBSCRIPTION" => msg,
                _ if retry > 0 => "RATE_LIMITED".into(),
                _ => "RPC_ERROR".into(),
            };
            (
                None,
                vec![],
                Some(reason),
                retry.max((15 << fails.clamp(0, 6)).min(600)),
            )
        }
    };
    let now = Utc::now().fixed_offset();
    let health = match error.as_deref() {
        None => "healthy",
        Some("WRONG_CHAIN") => "down",
        Some(_) if fails >= 2 => "down",
        _ => "degraded",
    };
    let update = nodes::ActiveModel {
        checked: Set(Some(now)),
        latency: Set(Some(elapsed)),
        height: Set(height),
        capabilities: Set(json!(caps)),
        retry_at: Set(Some(now + chrono::Duration::seconds(delay.into()))),
        requested: Set(false),
        failures: Set(if error.is_none() { 0 } else { fails + 1 }),
        health: Set(health.into()),
        last_ok: Set(if error.is_none() {
            Some(now)
        } else {
            node.last_ok
        }),
        error: Set(error),
        ..Default::default()
    };
    nodes::Entity::update_many()
        .set(update)
        .filter(N::Id.eq(node.id))
        .filter(N::Revision.eq(node.revision))
        .exec(&app.db)
        .await?;
    Ok(())
}
pub(super) async fn check_due(app: &App) -> Result<()> {
    let tx = app.db.begin().await?;
    let monitored = chains::Entity::find()
        .filter(chains::Column::Monitoring.eq(true))
        .select_only()
        .column(chains::Column::Chain)
        .into_tuple::<i32>()
        .all(&tx)
        .await?;
    let mut nodes = nodes::Entity::find()
        .filter(N::Enabled.eq(true))
        .filter(N::Removed.eq(false))
        .filter(
            Condition::any()
                .add(N::Chain.is_in(monitored))
                .add(N::Requested.eq(true)),
        )
        .filter(
            Condition::any()
                .add(N::RetryAt.is_null())
                .add(N::RetryAt.lte(Utc::now())),
        )
        .order_by_desc(N::Requested)
        .order_by_desc(N::RetryAt.is_null())
        .order_by_asc(N::RetryAt)
        .order_by_asc(N::Id)
        .limit(32)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .all(&tx)
        .await?;
    let lease = Utc::now().fixed_offset() + chrono::Duration::seconds(45);
    for node in &mut nodes {
        node.revision += 1;
        nodes::Entity::update(nodes::ActiveModel {
            id: Set(node.id),
            revision: Set(node.revision),
            retry_at: Set(Some(lease)),
            ..Default::default()
        })
        .exec_without_returning(&tx)
        .await?;
    }
    tx.commit().await?;
    if nodes.is_empty() {
        return Ok(());
    }
    stream::iter(nodes)
        .for_each_concurrent(8, |node| async move {
            if let Err(e) = check(app, node).await {
                tracing::warn!(%e,"RPC status update failed");
            }
        })
        .await;
    crate::http::realtime::rpc_changed(app).await?;
    Ok(())
}
// Public reads are for operator diagnostics only. Signing and local ledger
// ingestion use the deployment-bound transports in rpc.rs.
pub(super) async fn lookup(app: &App, id: i32, hash: &str) -> Result<Value> {
    ensure!(
        hash.parse::<alloy::primitives::B256>().is_ok(),
        "INVALID_TRANSACTION"
    );
    let nodes = nodes::Entity::find()
        .filter(N::Chain.eq(id))
        .filter(N::Enabled.eq(true))
        .filter(N::Removed.eq(false))
        .filter(N::Health.eq("healthy"))
        .filter(N::Checked.gt(Utc::now() - chrono::Duration::minutes(3)))
        .all(&app.db)
        .await?;
    let mut candidates: Vec<_> = nodes
        .into_iter()
        .map(|n| {
            let score = -(1.0 - rand::random::<f64>()).ln()
                * f64::from(n.latency.unwrap_or(1).max(1))
                / f64::from(n.weight);
            (n, score)
        })
        .collect();
    candidates.sort_by(|(a, x), (b, y)| {
        b.pinned
            .cmp(&a.pinned)
            .then((a.purpose == "read").cmp(&(b.purpose == "read")))
            .then(x.total_cmp(y))
    });
    let mut sources = std::collections::HashSet::new();
    let mut replies = Vec::new();
    for (node, _) in candidates.into_iter().take(6) {
        let provider = node.provider.clone();
        if sources.contains(&provider) {
            continue;
        }
        let result = timeout(Duration::from_secs(4), async {
            let mut client = Client::connect(app, &node).await?;
            client.identity(id).await?;
            client
                .call("eth_getTransactionReceipt", json!([hash]))
                .await
        })
        .await;
        if let Ok(Ok(receipt)) = result
            && (receipt.is_null() || field(&receipt, "transactionHash")?.eq_ignore_ascii_case(hash))
        {
            sources.insert(provider.clone());
            replies.push(json!({"provider":provider,"found":!receipt.is_null(),"block":receipt["blockNumber"],"hash":receipt["blockHash"],"status":receipt["status"]}));
            if replies.len() == 2 {
                break;
            }
        }
    }
    ensure!(!replies.is_empty(), "NO_HEALTHY_RPC");
    Ok(json!({"results":replies}))
}
