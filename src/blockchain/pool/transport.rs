use crate::blockchain::rpc::RpcValue;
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

/// A path segment of this length is always treated as an API key.
const KEY_LENGTH: usize = 25;

/// Whether a part of an address reads like a route or network name, such as
/// `polygon-mainnet`, `v2` or `42161`. Anything else may be an API key.
fn readable(text: &str) -> bool {
    text.split(['-', '_', '.']).all(|word| {
        let name = word.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = word.len() - name.len();
        name.len() <= 20
            && name.bytes().all(|b| b.is_ascii_lowercase())
            && digits <= if name.is_empty() { 8 } else { 2 }
    })
}

fn digest(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    format!(
        "key-{}",
        alloy::primitives::hex::encode(&digest.as_ref()[..8])
    )
}

/// An address from a public list, or one that is already stored in the clear.
pub(super) fn normalize(raw: &str) -> Result<Url> {
    let url = parse(raw)?;
    ensure!(
        url.path().split('/').all(|s| s.len() < KEY_LENGTH),
        "INVALID_RPC_URL"
    );
    Ok(url)
}

/// Split an operator address into the full URL and a form without its API key,
/// which can be in the path or in a subdomain. The digest keeps two keys of one
/// provider apart.
pub(super) fn conceal(raw: &str) -> Result<(Url, Url)> {
    let url = parse(raw)?;
    let path = url
        .path()
        .split('/')
        .map(|segment| {
            if segment.len() < 8 || (segment.len() < KEY_LENGTH && readable(segment)) {
                segment.to_owned()
            } else {
                digest(segment)
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    let labels: Vec<_> = url
        .domain()
        .context("INVALID_RPC_URL")?
        .split('.')
        .collect();
    let registered = labels.len().saturating_sub(2);
    let host = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            if index >= registered || label.len() < 16 || readable(label) {
                (*label).to_owned()
            } else {
                digest(label)
            }
        })
        .collect::<Vec<_>>()
        .join(".");
    let mut shown = url.clone();
    shown.set_path(&path);
    shown.set_host(Some(&host)).context("INVALID_RPC_URL")?;
    Ok((url, shown))
}

pub(super) fn parse(raw: &str) -> Result<Url> {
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
            && url
                .path()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b)),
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

/// Resolves a name on every new connection and drops addresses that are not
/// public, so a DNS change cannot point a payment read at an internal host.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let peers: Vec<_> = lookup_host((name.as_str(), 443))
                .await?
                .filter(|peer| public(peer.ip()))
                .collect();
            if peers.is_empty() {
                return Err("NO_PUBLIC_ADDRESS".into());
            }
            let peers: reqwest::dns::Addrs = Box::new(peers.into_iter());
            Ok(peers)
        })
    }
}

fn headers(key: Option<&str>) -> Result<reqwest::header::HeaderMap> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(key) = key {
        let mut value = reqwest::header::HeaderValue::from_str(key)?;
        value.set_sensitive(true);
        headers.insert("x-api-key", value);
    }
    Ok(headers)
}

/// The client that payment reads use for an endpoint added in the dashboard.
pub(super) fn live(key: Option<&str>) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .dns_resolver(std::sync::Arc::new(PublicOnly))
        .default_headers(headers(key)?)
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
async fn exchange<T: RpcValue>(ws: &mut Socket, payload: &Value) -> Result<T> {
    ws.send(Message::text(payload.to_string())).await?;
    while let Some(frame) = ws.next().await {
        if let Message::Text(text) = frame? {
            ensure!(text.len() <= 8 * 1024 * 1024, "RESPONSE_TOO_LARGE");
            let response = T::parse(text.as_bytes())?;
            if payload.is_array() || response["id"].integer() == payload["id"].as_i64() {
                return Ok(response);
            }
        }
    }
    bail!("RPC_CLOSED")
}
pub(crate) async fn local_read<T: RpcValue>(url: &Url, payload: &Value) -> Result<T> {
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
        let url = super::address(app, node)?;
        // Only endpoints in the imported deployment can use private transports.
        // Dashboard credentials must never be attached to these requests.
        if app.networks.get(node.chain)?.configured(&url) {
            if url.scheme().starts_with("ws") {
                let (ws, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
                return Ok(Self::Ws(Box::new(ws)));
            }
            return Ok(Self::Http(app.http.clone(), url));
        }
        Self::public(url, super::credential(app, node)?.as_deref()).await
    }

    async fn public(url: Url, key: Option<&str>) -> Result<Self> {
        let host = url.domain().context("INVALID_RPC_URL")?;
        // Pin the validated peer for TLS as well as HTTP. Never follow redirects.
        let peer = lookup_host((host, 443))
            .await?
            .find(|s| public(s.ip()))
            .context("NO_PUBLIC_ADDRESS")?;
        let headers = headers(key)?;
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
                // The address can contain a key, so errors never carry it.
                let result = client
                    .post(url.clone())
                    .json(&request)
                    .send()
                    .await
                    .map_err(reqwest::Error::without_url)?;
                if result.status() == 429 {
                    let seconds = result
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse::<u32>().ok())
                        .unwrap_or(60);
                    bail!("RATE_LIMITED:{}", seconds.clamp(15, 86400))
                }
                let result = result
                    .error_for_status()
                    .map_err(reqwest::Error::without_url)?;
                bounded_json(result, 2 * 1024 * 1024).await?
            }
            Self::Ws(ws) => exchange(ws, &request).await?,
        };
        ensure!(
            reply["id"] == 1 && reply.get("result").is_some() && reply["error"].is_null(),
            "RPC_ERROR"
        );
        Ok(reply["result"].take())
    }

    async fn identity(&mut self, id: i64) -> Result<()> {
        ensure!(
            number(&self.call("eth_chainId", json!([])).await?)? == id,
            "WRONG_CHAIN"
        );
        Ok(())
    }

    async fn subscribe(&mut self) -> Result<String> {
        let id = self.call("eth_subscribe", json!(["newHeads"])).await?;
        Ok(id
            .as_str()
            .filter(|s| !s.is_empty())
            .context("NO_SUBSCRIPTION")?
            .to_owned())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Subscription {
    Imported(Url),
    Public { url: Url, key: Option<String> },
}

impl Subscription {
    async fn open(&self, chain: i64) -> Result<(Box<Socket>, String)> {
        timeout(Duration::from_secs(8), async {
            let mut client = match self {
                Self::Imported(url) => {
                    let (socket, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
                    Client::Ws(Box::new(socket))
                }
                Self::Public { url, key } => Client::public(url.clone(), key.as_deref()).await?,
            };
            client.identity(chain).await?;
            let id = client.subscribe().await?;
            let Client::Ws(socket) = client else {
                bail!("NO_SUBSCRIPTION")
            };
            Ok((socket, id))
        })
        .await?
    }

    pub(crate) async fn check(&self, chain: i64) -> Result<()> {
        // Transport errors can contain a private URL or response body.
        self.open(chain)
            .await
            .ok()
            .context("RPC_SUBSCRIPTION_FAILED")?;
        Ok(())
    }

    pub(crate) async fn listen(
        &self,
        chain: i64,
        hints: &tokio::sync::watch::Sender<Option<i64>>,
    ) -> Result<()> {
        let (mut socket, id) = self.open(chain).await?;
        loop {
            let frame = timeout(Duration::from_secs(90), socket.next())
                .await?
                .context("RPC_CLOSED")??;
            let Message::Text(text) = frame else { continue };
            ensure!(text.len() <= 1024 * 1024, "RESPONSE_TOO_LARGE");
            let event: Value = serde_json::from_str(&text)?;
            let params = &event["params"];
            if event["method"] != "eth_subscription" || params["subscription"] != id {
                continue;
            }
            let height = number(&params["result"]["number"])?;
            hints.send_if_modified(|last| {
                if *last == Some(height) {
                    return false;
                }
                *last = Some(height);
                true
            });
        }
    }
}

async fn probe(app: &App, node: &nodes::Model) -> Result<(i64, Vec<&'static str>)> {
    let mut client = Client::connect(app, node).await?;
    let net = app.networks.get(node.chain)?;
    let expected = if node.source == "operator" {
        net.evm_id
    } else {
        i64::from(node.chain)
    };
    client.identity(expected).await?;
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
        client.subscribe().await?;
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
        .filter(
            N::Chain.is_in(
                app.networks
                    .iter()
                    .filter(|net| net.runtime.running())
                    .map(|net| net.id),
            ),
        )
        .filter(N::Enabled.eq(true))
        .filter(N::Removed.eq(false))
        .filter(
            Condition::any()
                .add(N::Chain.is_in(monitored))
                .add(N::Role.ne("monitor"))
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
            if !app.networks.running(node.chain) {
                return;
            }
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
            client.identity(i64::from(id)).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscription_checks_chain_and_only_forwards_matching_new_heads() -> Result<()> {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("ws://{}", server.local_addr()?).parse()?;
        let endpoint = Subscription::Imported(url);
        let (hints, mut receiver) = tokio::sync::watch::channel(None);
        let serve = async {
            let (socket, _) = server.accept().await?;
            let mut socket = tokio_tungstenite::accept_async(socket).await?;
            for (method, params, result) in [
                ("eth_chainId", json!([]), "0x38"),
                ("eth_subscribe", json!(["newHeads"]), "heads"),
            ] {
                let frame = socket.next().await.context("closed")??;
                let request: Value = serde_json::from_str(frame.to_text()?)?;
                assert_eq!(request["method"], method);
                assert_eq!(request["params"], params);
                let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                socket.send(Message::text(reply.to_string())).await?;
            }
            let events = [("heads", "0x2a"), ("other", "0x29"), ("heads", "0x2a")];
            for (index, (id, height)) in events.into_iter().enumerate() {
                let event = json!({"jsonrpc":"2.0","method":"eth_subscription",
                    "params":{"subscription":id,"result":{"number":height}}});
                socket.send(Message::text(event.to_string())).await?;
                if index == 0 {
                    timeout(Duration::from_secs(2), receiver.changed()).await??;
                    assert_eq!(*receiver.borrow_and_update(), Some(42));
                }
            }
            socket.close(None).await?;
            Ok::<_, anyhow::Error>(())
        };
        let (served, result) = tokio::join!(serve, endpoint.listen(56, &hints));
        served?;
        assert!(result.is_err());
        assert!(!receiver.has_changed()?);
        Ok(())
    }

    #[test]
    fn a_key_in_the_path_is_never_shown() {
        let key = "abcdefghijklmnopqrstuvwxyz012345";
        let raw = format!("https://eth.provider.example/v2/{key}");
        assert!(normalize(&raw).is_err());
        let (full, shown) = conceal(&raw).unwrap();
        assert_eq!(full.as_str(), raw);
        assert!(!shown.as_str().contains(&key[..8]));
        assert!(normalize(shown.as_str()).is_ok());
        let (_, other) = conceal(&raw.replace("abc", "xyz")).unwrap();
        assert_ne!(shown, other);
        let (full, shown) = conceal("https://node.example/rpc").unwrap();
        assert_eq!(full, shown);
        for invalid in [
            "http://node.example",
            "https://127.0.0.1",
            "https://user:pass@node.example",
            "https://node.example?key=1",
            "https://node.example:8545",
        ] {
            assert!(conceal(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn short_and_subdomain_keys_are_concealed() {
        for (raw, part) in [
            ("https://node.example/v2/a1b2c3d4e5", "a1b2c3d4e5"),
            ("https://node.example/AbCdEfGhIjKl", "AbCdEfGhIjKl"),
            (
                "https://9f8e7d6c5b4a39281706.rpc.example/",
                "9f8e7d6c5b4a39281706",
            ),
        ] {
            let (full, shown) = conceal(raw).unwrap();
            assert_eq!(full.as_str(), raw);
            assert!(!shown.as_str().contains(part), "{shown}");
            assert!(normalize(shown.as_str()).is_ok());
        }
        for chain in super::super::seeds().unwrap() {
            for raw in chain.endpoints {
                let (full, shown) = conceal(&raw).unwrap();
                assert_eq!(full, shown);
            }
        }
    }

    #[test]
    fn internal_addresses_are_not_public() {
        for ip in ["127.0.0.1", "10.0.0.1", "169.254.169.254", "::1", "fd00::1"] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        assert!(public("1.1.1.1".parse().unwrap()));
    }
}
