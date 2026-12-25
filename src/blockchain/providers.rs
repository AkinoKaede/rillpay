//! Scheduling for the public providers verified at deployment import.
use super::networks::{Chain, Endpoint, Route, provider_group};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct Method {
    failures: u32,
    retry: Option<Instant>,
    penalized_until: Option<Instant>,
    latency_ms: Option<u64>,
}

impl Method {
    fn record(&mut self, success: bool, elapsed: Duration, now: Instant) {
        if success {
            self.failures = 0;
            self.retry = None;
            self.penalized_until = None;
            let ms = elapsed.as_millis() as u64;
            self.latency_ms = Some((self.latency_ms.unwrap_or(ms) * 3 + ms) / 4);
        } else if self.retry.is_none_or(|until| now >= until) {
            self.failures = self.failures.saturating_add(1);
            self.penalized_until = Some(now + Duration::from_secs(10));
            if self.failures.is_multiple_of(3) {
                // Like GMPay, penalize consecutive failures for this operation
                // for 1, 3, 6, ... minutes. A successful read resets the streak.
                let level = (self.failures / 3).min(11);
                let minutes = (level * (level + 1) / 2).min(60);
                self.retry = Some(now + Duration::from_secs(u64::from(minutes) * 60));
            }
        }
    }
}

#[derive(Default)]
struct Observations {
    methods: BTreeMap<String, Method>,
    limited_until: Option<Instant>,
    tip: Option<(i64, Instant)>,
    last: Option<(Instant, bool, Duration)>,
}

#[derive(Default)]
pub(super) struct Health {
    observations: Mutex<Observations>,
    busy: AtomicUsize,
}

pub(super) const SPARE_DELAY: Duration = Duration::from_millis(200);

pub(super) struct InFlight<'a> {
    health: &'a Health,
    method: &'a str,
    start: Instant,
    complete: bool,
}

impl InFlight<'_> {
    pub(super) fn finish(mut self, ok: bool, tip: Option<i64>) -> Duration {
        let elapsed = self.start.elapsed();
        self.health.record(self.method, ok, elapsed, tip);
        self.complete = true;
        elapsed
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.health.busy.fetch_sub(1, Ordering::Relaxed);
        // The losing read of a quorum is cancelled. Temporarily move a
        // straggler back without counting the cancellation as a failure.
        if !self.complete && self.start.elapsed() >= SPARE_DELAY {
            let mut state = self.health.observations();
            let method = state.methods.entry(self.method.to_owned()).or_default();
            method.penalized_until = Some(Instant::now() + Duration::from_secs(10));
        }
    }
}

impl Health {
    pub(super) fn start<'a>(&'a self, method: &'a str) -> InFlight<'a> {
        self.busy.fetch_add(1, Ordering::Relaxed);
        InFlight {
            health: self,
            method,
            start: Instant::now(),
            complete: false,
        }
    }

    fn observations(&self) -> std::sync::MutexGuard<'_, Observations> {
        self.observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn limited(&self, seconds: u64) {
        let mut state = self.observations();
        let until = Instant::now() + Duration::from_secs(seconds.clamp(1, 3600));
        state.limited_until = Some(state.limited_until.map_or(until, |old| old.max(until)));
    }

    fn record(&self, method: &str, ok: bool, elapsed: Duration, tip: Option<i64>) {
        let mut state = self.observations();
        let now = Instant::now();
        state.last = Some((now, ok, elapsed));
        if let Some(height) = tip {
            state.tip = Some((height, now));
        }
        state
            .methods
            .entry(method.to_owned())
            .or_default()
            .record(ok, elapsed, now);
    }

    /// Report completed gateway requests, independently of dashboard probes.
    pub(super) fn snapshot(&self) -> Value {
        let state = self.observations();
        let Some((at, ok, elapsed)) = state.last else {
            return serde_json::json!({"health": "untested"});
        };
        let fresh = Duration::from_secs(180);
        let health = if at.elapsed() > fresh {
            "stale"
        } else if !ok
            || state
                .limited_until
                .is_some_and(|until| until > Instant::now())
        {
            "degraded"
        } else {
            "healthy"
        };
        let height = state
            .tip
            .filter(|(_, at)| at.elapsed() <= fresh)
            .map(|(h, _)| h);
        serde_json::json!({"health": health, "latency": elapsed.as_millis(), "height": height})
    }

    pub(super) fn available(&self, method: &str) -> bool {
        self.priority(method, None, Instant::now()).is_some()
    }

    fn priority(
        &self,
        method: &str,
        height: Option<i64>,
        now: Instant,
    ) -> Option<(bool, bool, usize, u64)> {
        let state = self.observations();
        let stats = state.methods.get(method);
        if state.limited_until.is_some_and(|until| now < until)
            || stats.and_then(|s| s.retry).is_some_and(|until| now < until)
        {
            return None;
        }
        let behind = state.tip.is_some_and(|(tip, at)| {
            now.duration_since(at) < Duration::from_secs(2) && height.is_some_and(|h| h > tip)
        });
        let penalized = stats
            .and_then(|s| s.penalized_until)
            .is_some_and(|until| now < until);
        let busy = self.busy.load(Ordering::Relaxed);
        let latency = stats
            .filter(|s| s.failures == 0)
            .and_then(|s| s.latency_ms)
            .unwrap_or(0);
        Some((behind, penalized, busy, latency / 100))
    }
}

pub(super) fn operation(payload: &Value) -> &str {
    if payload.is_array() && payload[0]["method"] == "eth_getLogs" {
        "log_batch"
    } else if payload.is_array() {
        "block_batch"
    } else {
        payload["method"].as_str().unwrap_or_default()
    }
}

pub(super) fn candidates(chain: &Chain, payload: &Value) -> Vec<Arc<Endpoint>> {
    let method = operation(payload);
    // Preserve operator order and the original broadcast path. Monitoring
    // endpoints cannot vote, submit a transaction or join the scanner here.
    if !chain.public_rpc
        || !(method.starts_with("eth_get")
            || matches!(
                method,
                "block_batch"
                    | "log_batch"
                    | "eth_blockNumber"
                    | "eth_call"
                    | "eth_estimateGas"
                    | "eth_gasPrice"
            ))
    {
        return chain.senders();
    }
    let height = match method {
        "block_batch" => payload
            .as_array()
            .and_then(|batch| batch.last())
            .and_then(|last| last["id"].as_i64()),
        "eth_getBlockByNumber" | "eth_getBlockReceipts" => {
            super::decoder::number(&payload["params"][0]).ok()
        }
        _ => None,
    };
    let now = Instant::now();
    let turn = chain.next_provider.fetch_add(1, Ordering::Relaxed);
    let routing = chain.runtime.routing();
    let mut nodes: Vec<_> = chain
        .http
        .iter()
        .filter(|node| routing.choice(&node.url) != Some(Route::Off))
        .cloned()
        .collect();
    nodes.extend(
        chain
            .reserves
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|node| routing.choice(&node.url).is_none())
            .cloned(),
    );
    if nodes.is_empty() {
        return nodes;
    }
    let start = turn % nodes.len();
    nodes.rotate_left(start);
    let mut ranked = nodes
        .into_iter()
        .filter_map(|node| {
            node.health
                .priority(method, height, now)
                .map(|priority| (priority, node))
        })
        .collect::<Vec<_>>();
    // Occasionally explore equally available providers so an old slow
    // response cannot leave a recovered endpoint idle indefinitely.
    if turn.is_multiple_of(16) {
        ranked.sort_by_key(|((behind, penalized, busy, _), _)| (*behind, *penalized, *busy));
    } else {
        ranked.sort_by_key(|(priority, _)| *priority);
    }
    // Explicit backup senders and automatic reserves are tried after primaries.
    ranked.sort_by_key(|(_, node)| {
        routing.choice(&node.url) == Some(Route::Fallback)
            || !chain.http.iter().any(|primary| Arc::ptr_eq(primary, node))
    });
    ranked.into_iter().map(|(_, node)| node).collect()
}

/// Endpoints for a read that needs agreement. Dashboard nodes join here only,
/// because `candidates` also serves reads that accept a single answer.
pub(super) fn voters(chain: &Chain, payload: &Value) -> Vec<Arc<Endpoint>> {
    let trusted = candidates(chain, payload);
    let managed = chain.runtime.routing().nodes.clone();
    if managed.is_empty() || !chain.public_rpc {
        return trusted;
    }
    // One operator must not vote twice through a second address.
    let mut groups: BTreeSet<_> = trusted
        .iter()
        .filter_map(|node| provider_group(&node.url).ok().map(str::to_owned))
        .collect();
    let (method, now) = (operation(payload), Instant::now());
    let (mut ready, mut spare) = (Vec::new(), Vec::new());
    for node in managed {
        let Some(settings) = &node.managed else {
            continue;
        };
        let Some((behind, penalized, busy, latency)) = node.health.priority(method, None, now)
        else {
            continue;
        };
        let latency = latency * 100 / settings.weight.max(1);
        let rank = (behind, penalized, !settings.pinned, busy, latency);
        if settings.fallback || behind || penalized {
            spare.push(((settings.fallback, rank), node));
        } else {
            ready.push((rank, node));
        }
    }
    ready.sort_by_key(|(rank, _)| *rank);
    spare.sort_by_key(|(rank, _)| *rank);
    // Alternate, so the first pair can always reach a valid quorum.
    let mut trusted = trusted.into_iter();
    let mut ready = ready.into_iter().map(|(_, node)| node);
    let mut nodes = Vec::new();
    loop {
        let pair = [trusted.next(), ready.next()];
        if pair.iter().all(Option::is_none) {
            break;
        }
        nodes.extend(pair.into_iter().flatten());
    }
    nodes.extend(spare.into_iter().map(|(_, node)| node));
    nodes.retain(|node| {
        node.trusted()
            || provider_group(&node.url).is_ok_and(|group| groups.insert(group.to_owned()))
    });
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::networks::Managed;
    use serde_json::json;
    use std::sync::RwLock;

    fn managed(url: &str, fallback: bool, weight: u64) -> Arc<Endpoint> {
        Endpoint::managed(
            url.parse().unwrap(),
            Managed {
                client: reqwest::Client::new(),
                weight,
                pinned: false,
                fallback,
                fingerprint: 0,
            },
        )
    }

    #[test]
    fn dashboard_nodes_vote_but_never_answer_alone() {
        let chain = Chain {
            id: 1,
            evm_id: 1,
            public_rpc: true,
            start_block: 1,
            http: ["https://rpc.first.example", "https://rpc.second.example"]
                .map(|url| Endpoint::new(url.parse().unwrap()))
                .into(),
            reserves: RwLock::default(),
            next_provider: AtomicUsize::new(0),
            runtime: crate::networks::Runtime::default(),
            ws: None,
            deployment: Value::Null,
        };
        chain.runtime.routing.write().unwrap().nodes = vec![
            managed("https://spare.example", true, 1),
            managed("https://live.example", false, 1),
            managed("https://other.first.example", false, 1),
        ];
        let read = json!({"method":"eth_getBalance"});
        let hosts = |nodes: Vec<Arc<Endpoint>>| {
            nodes
                .iter()
                .map(|n| n.url.host_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let order = voters(&chain, &read);
        assert!(order[0].trusted() && !order[1].trusted());
        let order = hosts(order);
        assert_eq!(order.len(), 4);
        assert_eq!(order[1], "live.example");
        assert_eq!(order[3], "spare.example");
        assert!(candidates(&chain, &read).iter().all(|n| n.trusted()));
        // A failing dashboard node moves behind every trusted provider.
        let live = chain.runtime.routing().nodes[1].clone();
        live.health
            .record("eth_getBalance", false, Duration::ZERO, None);
        let order = voters(&chain, &read);
        assert!(order[0].trusted() && order[1].trusted());

        // A second address for the same provider can take over its vote once
        // the imported endpoint is disabled or set to monitoring only.
        chain
            .runtime
            .routing
            .write()
            .unwrap()
            .choices
            .insert("https://rpc.first.example".into(), Route::Off);
        let order = hosts(voters(&chain, &read));
        assert!(order.contains(&"other.first.example".into()));
        assert!(!order.contains(&"rpc.first.example".into()));
    }

    #[test]
    fn cooldown_escalates_only_after_consecutive_failures() {
        let mut method = Method::default();
        let mut now = Instant::now();
        for seconds in [
            60, 180, 360, 600, 900, 1260, 1680, 2160, 2700, 3300, 3600, 3600,
        ] {
            for _ in 0..3 {
                method.record(false, Duration::ZERO, now);
            }
            let next = now + Duration::from_secs(seconds);
            assert_eq!(method.retry, Some(next));
            method.record(false, Duration::ZERO, now);
            now = next;
        }
        method.record(true, Duration::from_millis(42), now);
        assert_eq!(method.failures, 0);
        assert_eq!(method.retry, None);
        assert_eq!(method.latency_ms, Some(42));
    }

    #[test]
    fn scheduling_respects_method_load_tip_and_rate_limits() {
        let mut chain = Chain {
            id: 1,
            evm_id: 1,
            public_rpc: true,
            start_block: 1,
            http: ["https://first.example", "https://second.example"]
                .map(|url| Endpoint::new(url.parse().unwrap()))
                .into(),
            reserves: RwLock::default(),
            next_provider: AtomicUsize::new(0),
            runtime: crate::networks::Runtime::default(),
            ws: None,
            deployment: Value::Null,
        };
        let first = &chain.http[0].health;
        let logs = json!({"method":"eth_getLogs"});
        let block = json!({"method":"eth_getBlockByNumber","params":["0x10",true]});
        let mut guard = first.start("eth_getLogs");
        assert_eq!(candidates(&chain, &logs)[0].url, chain.http[1].url);
        guard.start -= SPARE_DELAY;
        drop(guard);
        assert_eq!(first.busy.load(Ordering::Relaxed), 0);
        assert_eq!(first.observations().methods["eth_getLogs"].failures, 0);
        assert_eq!(candidates(&chain, &logs)[0].url, chain.http[1].url);
        first.record("eth_blockNumber", true, Duration::ZERO, Some(15));
        assert_eq!(candidates(&chain, &block)[0].url, chain.http[1].url);
        for _ in 0..3 {
            first.record("eth_getLogs", false, Duration::ZERO, None);
        }
        assert_eq!(candidates(&chain, &logs).len(), 1);
        assert_eq!(candidates(&chain, &block).len(), 2);
        assert!(
            first
                .priority(
                    "eth_getLogs",
                    None,
                    Instant::now() + Duration::from_secs(61)
                )
                .is_some()
        );
        first.limited(5);
        assert_eq!(candidates(&chain, &block).len(), 1);
        assert_eq!(
            candidates(&chain, &json!({"method":"eth_sendRawTransaction"}))[0].url,
            chain.http[0].url
        );
        let reserve = Endpoint::new("https://reserve.example".parse().unwrap());
        chain.reserves.write().unwrap().push(reserve.clone());
        let eligible = candidates(&chain, &logs);
        assert_eq!(eligible.len(), 2);
        assert!(eligible.iter().any(|node| Arc::ptr_eq(node, &reserve)));
        assert_eq!(
            candidates(&chain, &json!({"method":"eth_sendRawTransaction"})).len(),
            2
        );
        chain.public_rpc = false;
        assert_eq!(candidates(&chain, &logs)[0].url, chain.http[0].url);
    }
}
