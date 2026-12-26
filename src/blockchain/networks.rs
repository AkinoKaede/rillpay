use crate::field;
use alloy::primitives::Address;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
    path::Path as FsPath,
    sync::{
        Arc, LazyLock, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize},
    },
};
use url::{Host, Url};

/// Chain ID of every bundled Anvil network. No live network may use it.
pub const LOCAL_CHAIN_ID: i64 = 31337;

/// Earlier releases included this chain in deployment journals and database rows.
pub(crate) const RETIRED_BLAST: i32 = 81457;

#[derive(serde::Deserialize)]
struct Devnet {
    id: i32,
    port: u16,
    manifest: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Network {
    pub chain_id: i32,
    pub slug: String,
    pub native: String,
    #[serde(default = "default_confirmation_mode")]
    pub default_confirmation_mode: String,
    pub default_confirmations: i32,
    pub name: String,
}

fn default_confirmation_mode() -> String {
    "confirmations".into()
}

pub static CATALOG: LazyLock<Vec<Network>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../resources/networks.json")).expect("Network catalog")
});

pub fn catalog_entry(id: i32) -> Option<&'static Network> {
    CATALOG.iter().find(|n| n.chain_id == id)
}

/// An operator endpoint. The URL often contains an API key, so it has no Debug
/// or Display form and must never reach a log line or an API response.
pub struct Endpoint {
    pub url: Url,
    pub(super) health: super::providers::Health,
    /// Set after the endpoint has proved that it serves the expected chain.
    pub verified: AtomicBool,
    /// Present on endpoints added in the dashboard.
    pub(super) managed: Option<Managed>,
}

/// How the gateway uses an endpoint added in the dashboard. It can add a vote
/// to a quorum, but a result always needs an imported or bundled provider too.
pub(crate) struct Managed {
    /// Carries the credential and only connects to public addresses.
    pub client: reqwest::Client,
    pub weight: u64,
    pub pinned: bool,
    pub fallback: bool,
    /// Changes when the stored configuration does.
    pub fingerprint: u64,
}

impl Endpoint {
    pub(crate) fn new(url: Url) -> Arc<Self> {
        Arc::new(Self {
            url,
            health: super::providers::Health::default(),
            verified: AtomicBool::new(false),
            managed: None,
        })
    }

    pub(crate) fn managed(url: Url, managed: Managed) -> Arc<Self> {
        Arc::new(Self {
            url,
            health: super::providers::Health::default(),
            verified: AtomicBool::new(false),
            managed: Some(managed),
        })
    }

    pub(super) fn trusted(&self) -> bool {
        self.managed.is_none()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    Primary,
    Fallback,
    Off,
}

#[derive(Default)]
pub(crate) struct Routing {
    pub choices: BTreeMap<String, Route>,
    pub nodes: Vec<Arc<Endpoint>>,
}

impl Routing {
    pub fn choice(&self, url: &Url) -> Option<Route> {
        self.choices.get(super::pool::endpoint_key(url)).copied()
    }
}

/// Dashboard settings of one network. `settings::worker` refreshes them.
#[derive(Default)]
pub(crate) struct Runtime {
    pub(super) disabled: tokio::sync::watch::Sender<bool>,
    pub(super) routing: RwLock<Routing>,
    pub(super) subscriptions: tokio::sync::watch::Sender<Vec<super::pool::Subscription>>,
    /// Zero means the default interval.
    pub(super) poll_ms: AtomicU64,
}

impl Runtime {
    pub(crate) fn running(&self) -> bool {
        !*self.disabled.borrow()
    }

    /// Drop the entire worker (including sockets and in-flight backfills) on
    /// shutdown or disable. A restart always reloads the last committed scan cursor.
    #[cfg(test)]
    pub(crate) async fn while_running<F: Future<Output = ()>>(&self, worker: impl Fn() -> F) {
        let (_tx, stop) = tokio::sync::watch::channel(false);
        self.while_running_until(stop, worker).await;
    }

    pub(crate) async fn while_running_until<F: Future<Output = ()>>(
        &self,
        mut stop: tokio::sync::watch::Receiver<bool>,
        worker: impl Fn() -> F,
    ) {
        let mut state = self.disabled.subscribe();
        while !*stop.borrow() {
            let ready = tokio::select! {
                biased;
                _ = stop.changed() => return,
                res = state.wait_for(|disabled| !disabled) => res.is_ok(),
            };
            if !ready {
                return;
            }
            tokio::select! {
                biased;
                _ = stop.changed() => return,
                _ = state.changed() => (),
                () = worker() => return,
            }
        }
    }

    pub(crate) fn routing(&self) -> std::sync::RwLockReadGuard<'_, Routing> {
        self.routing.read().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Use the same domain grouping for import and live read quorums.
pub(crate) fn provider_group(url: &Url) -> Result<&str> {
    let domain = url
        .domain()
        .context("Invalid RPC hostname")?
        .trim_end_matches('.');
    let start = domain.rmatch_indices('.').nth(1).map_or(0, |(i, _)| i + 1);
    Ok(&domain[start..])
}

pub struct Chain {
    pub id: i32,
    pub public_rpc: bool,
    /// Chain ID reported by the node and signed into transactions.
    pub evm_id: i64,
    /// First block that can contain a payment.
    pub start_block: i64,
    pub http: Vec<Arc<Endpoint>>,
    /// Verified public read candidates. Broadcasts use the imported list.
    pub(crate) reserves: RwLock<Vec<Arc<Endpoint>>>,
    pub(crate) next_provider: AtomicUsize,
    pub(crate) runtime: Runtime,
    pub ws: Option<Url>,
    pub deployment: Value,
}

impl Chain {
    pub(crate) fn deployed(&self) -> impl Iterator<Item = &Url> {
        self.http.iter().map(|node| &node.url).chain(&self.ws)
    }

    pub(crate) fn configured(&self, url: &Url) -> bool {
        self.deployed()
            .any(|other| super::pool::endpoint_key(other) == super::pool::endpoint_key(url))
    }

    /// Imported senders stay in operator order within each priority tier.
    pub(crate) fn senders(&self) -> Vec<Arc<Endpoint>> {
        let routing = self.runtime.routing();
        let mut active = self
            .http
            .iter()
            .filter(|node| routing.choice(&node.url) != Some(Route::Off))
            .cloned()
            .collect::<Vec<_>>();
        active.sort_by_key(|node| routing.choice(&node.url) == Some(Route::Fallback));
        active
    }

    pub(crate) fn automatic(&self, url: &Url) -> bool {
        self.runtime.routing().choice(url).is_none()
    }
}

/// The networks this process may read and sign for.
pub struct Networks {
    pub live: bool,
    chains: BTreeMap<i32, Chain>,
}

const SHARED: [&str; 4] = ["registry", "deployer", "factory", "executor"];

impl Networks {
    pub fn get(&self, id: i32) -> Result<&Chain> {
        self.chains.get(&id).context("NETWORK_UNAVAILABLE")
    }

    pub fn contains(&self, id: i32) -> bool {
        self.chains.contains_key(&id)
    }

    pub fn running(&self, id: i32) -> bool {
        self.chains
            .get(&id)
            .is_some_and(|net| net.runtime.running())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Chain> {
        self.chains.values()
    }

    /// Contract and signer addresses, which are the same on every network.
    pub fn shared(&self) -> Result<&Value> {
        let first = self.chains.values().next();
        Ok(&first.context("No networks configured")?.deployment)
    }

    fn insert(&mut self, mut chain: Chain) -> Result<()> {
        // Addresses are normalized to their EIP-55 form because the API returns them as they are.
        for key in SHARED {
            let address: Address = field(&chain.deployment, key)?.parse()?;
            ensure!(!address.is_zero(), "Missing {key} on chain {}", chain.id);
            chain.deployment[key] = json!(address);
        }
        if let Some(first) = self.chains.values().next() {
            // One receiver address is valid on every network, so the shared CREATE2
            // deployment and signer must agree. Tokens are chain-specific.
            for key in SHARED {
                ensure!(
                    first.deployment[key] == chain.deployment[key],
                    "Mismatched {key} on chain {}",
                    chain.id
                );
            }
        }
        let id = chain.id;
        ensure!(
            self.chains.insert(id, chain).is_none(),
            "Duplicate chain {id}"
        );
        Ok(())
    }
}

fn manifest(path: &FsPath) -> Result<Value> {
    let bytes = std::fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("Invalid JSON in {}", path.display()))
}

/// Read a file that holds credentials. Refuse one that other users can open.
pub fn private_file(path: &FsPath) -> Result<Vec<u8>> {
    let shown = path.display();
    let mode = std::fs::metadata(path)
        .with_context(|| format!("Cannot read {shown}"))?
        .permissions()
        .mode();
    ensure!(
        mode & 0o077 == 0,
        "{shown} must not be accessible to other users (chmod 600)"
    );
    std::fs::read(path).with_context(|| format!("Cannot read {shown}"))
}

// Balances and receipts decide whether an order is paid, so the transport must
// be authenticated unless the node is on this machine or a private network.
pub(crate) fn endpoint(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).ok().context("Invalid RPC endpoint URL")?;
    let private = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        None => false,
    };
    ensure!(
        matches!(url.scheme(), "https" | "wss")
            || (private && matches!(url.scheme(), "http" | "ws")),
        "RPC endpoints must use https or wss, except on a loopback or private IP address"
    );
    Ok(url)
}

fn endpoints(urls: impl IntoIterator<Item = Url>) -> (Vec<Arc<Endpoint>>, Option<Url>) {
    let (http, ws): (Vec<_>, Vec<_>) = urls
        .into_iter()
        .partition(|url| url.scheme().starts_with("http"));
    let mut seen = BTreeSet::new();
    let http = http
        .into_iter()
        .filter(|url| seen.insert(url.clone()))
        .map(Endpoint::new)
        .collect();
    (http, ws.into_iter().next())
}

pub fn load_local(dir: &FsPath) -> Result<Networks> {
    let devnets: Vec<Devnet> =
        serde_json::from_str(include_str!("../../resources/devnets.json")).context("Devnets")?;
    let offset = std::env::var("RILLPAY_TEST_PORT_OFFSET")
        .unwrap_or_else(|_| "0".to_owned())
        .parse::<u16>()
        .context("Invalid RILLPAY_TEST_PORT_OFFSET")?;
    let mut networks = Networks {
        live: false,
        chains: BTreeMap::new(),
    };
    for net in devnets {
        let mut deployment = manifest(&dir.join(&net.manifest))?;
        ensure!(
            deployment["chain_id"] == LOCAL_CHAIN_ID,
            "Local Anvil required"
        );
        let payer: Address = field(&deployment, "payer")?.parse()?;
        deployment["payer"] = json!(payer);
        let port = net.port.checked_add(offset).context("Invalid Anvil port")?;
        let (http, ws) = endpoints([
            endpoint(&format!("http://127.0.0.1:{port}"))?,
            endpoint(&format!("ws://127.0.0.1:{port}"))?,
        ]);
        networks.insert(Chain {
            id: net.id,
            public_rpc: false,
            evm_id: LOCAL_CHAIN_ID,
            start_block: 1,
            http,
            reserves: RwLock::default(),
            next_provider: AtomicUsize::new(0),
            runtime: Runtime::default(),
            ws,
            deployment,
        })?;
    }
    networks.shared()?;
    Ok(networks)
}

pub(crate) fn configured_endpoints() -> Result<BTreeMap<i32, Vec<String>>> {
    let mut configured = BTreeMap::new();
    for net in CATALOG.iter() {
        if let Ok(value) = std::env::var(format!("RILLPAY_RPC_{}", net.chain_id)) {
            let mut urls = Vec::new();
            for raw in value.split_whitespace() {
                endpoint(raw)?;
                urls.push(raw.to_owned());
            }
            configured.insert(net.chain_id, urls);
        }
    }
    Ok(configured)
}

pub(crate) fn from_manifests(
    mut manifests: BTreeMap<i32, Value>,
    mut configured: BTreeMap<i32, Vec<String>>,
) -> Result<Networks> {
    let mut networks = Networks {
        live: true,
        chains: BTreeMap::new(),
    };
    for net in CATALOG.iter() {
        let urls = configured.remove(&net.chain_id);
        let Some(deployment) = manifests.remove(&net.chain_id) else {
            ensure!(
                urls.is_none(),
                "{} has endpoints but no deployment manifest",
                net.name
            );
            continue;
        };
        ensure!(
            deployment["chain_id"] == net.chain_id,
            "Invalid deployment on {}",
            net.name
        );
        let start_block = deployment["start_block"]
            .as_i64()
            .filter(|height| *height > 0)
            .with_context(|| format!("Missing start_block for {}", net.name))?;
        let urls = urls
            .unwrap_or_default()
            .iter()
            .map(|raw| endpoint(raw))
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("Invalid endpoint for {}", net.name))?;
        let (http, ws) = endpoints(urls);
        ensure!(!http.is_empty(), "{} needs an HTTPS endpoint", net.name);
        let public_rpc = deployment["public_rpc"] == true;
        if public_rpc {
            let groups = http
                .iter()
                .map(|node| provider_group(&node.url))
                .collect::<Result<BTreeSet<_>>>()?;
            ensure!(
                groups.len() >= 2 && groups.len() == http.len(),
                "Missing independent public RPC providers"
            );
        }
        networks.insert(Chain {
            id: net.chain_id,
            public_rpc,
            evm_id: net.chain_id.into(),
            start_block,
            http,
            reserves: RwLock::default(),
            next_provider: AtomicUsize::new(0),
            runtime: Runtime::default(),
            ws,
            deployment,
        })?;
    }
    ensure!(
        configured.is_empty() && manifests.is_empty(),
        "Unsupported RPC chain IDs: {:?}",
        configured.keys()
    );
    networks.shared()?;
    Ok(networks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deployment(chain: i64) -> Value {
        let address = |byte| Address::repeat_byte(byte);
        json!({"chain_id":chain,"start_block":100,"registry":address(1),
            "deployer":address(2),"factory":address(3),"executor":address(4)})
    }

    #[tokio::test]
    async fn disabling_cancels_workers_and_reactivation_restarts_them() {
        let runtime = Runtime::default();
        runtime.disabled.send_replace(true);
        let (started, mut events) = tokio::sync::mpsc::unbounded_channel();
        let worker = runtime.while_running(|| {
            let signal = started.clone();
            async move {
                signal.send("started").unwrap();
                std::future::pending::<()>().await;
            }
        });
        tokio::pin!(worker);
        assert!(futures_util::poll!(&mut worker).is_pending());
        assert!(events.try_recv().is_err());
        for _ in 0..2 {
            runtime.disabled.send_replace(false);
            assert!(futures_util::poll!(&mut worker).is_pending());
            assert_eq!(events.try_recv().unwrap(), "started");
            runtime.disabled.send_replace(true);
            assert!(futures_util::poll!(&mut worker).is_pending());
            assert_eq!(started.strong_count(), 1);
        }
    }

    #[test]
    fn plaintext_endpoints_must_be_private() {
        for valid in [
            "https://rpc.example/v2/key",
            "wss://rpc.example/key",
            "http://127.0.0.1:8545",
            "http://10.0.0.4:8545",
            "ws://[::1]:8546",
            "http://localhost:8545",
        ] {
            assert!(endpoint(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "http://rpc.example",
            "ws://8.8.8.8",
            "file:///etc/passwd",
            "http://localhost.example",
            "key",
        ] {
            let error = endpoint(invalid).err().unwrap();
            assert!(!format!("{error:#}").contains(invalid));
        }
    }

    #[test]
    fn live_networks_need_matching_deployments_and_endpoints() {
        let rpc = BTreeMap::from([(
            1,
            vec![
                "https://a.example/key".into(),
                "wss://a.example/key".into(),
                "https://b.example".into(),
            ],
        )]);
        assert!(from_manifests(BTreeMap::new(), rpc.clone()).is_err());
        assert!(
            from_manifests(
                BTreeMap::from([(1, deployment(LOCAL_CHAIN_ID))]),
                rpc.clone()
            )
            .is_err()
        );
        let networks = from_manifests(BTreeMap::from([(1, deployment(1))]), rpc).unwrap();
        let chain = networks.get(1).unwrap();
        assert!(networks.live && chain.evm_id == 1 && chain.start_block == 100);
        assert_eq!((chain.http.len(), chain.ws.is_some()), (2, true));
        assert!(networks.get(56).is_err());
    }

    #[test]
    fn duplicate_endpoint_cannot_supply_a_second_vote() {
        let mut manifest = deployment(1);
        manifest["public_rpc"] = json!(true);
        let urls = vec!["https://a.example".into(), "https://A.example:443/".into()];
        assert!(
            from_manifests(BTreeMap::from([(1, manifest)]), BTreeMap::from([(1, urls)])).is_err()
        );
    }

    #[test]
    fn live_networks_must_share_one_deployment() {
        let rpc = BTreeMap::from([
            (1, vec!["https://a.example".into()]),
            (8453, vec!["https://b.example".into()]),
        ]);
        let mut deployments = BTreeMap::from([(1, deployment(1)), (8453, deployment(8453))]);
        assert_eq!(
            from_manifests(deployments.clone(), rpc.clone())
                .unwrap()
                .iter()
                .count(),
            2
        );
        deployments.get_mut(&8453).unwrap()["deployer"] = json!(Address::repeat_byte(9));
        assert!(from_manifests(deployments, rpc).is_err());
    }
}
