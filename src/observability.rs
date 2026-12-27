use crate::{App, shared::sleep_or_stop, storage::entity::rpc_nodes};
use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{MatchedPath, Request},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::Response,
    routing::get,
};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QuerySelect,
    sea_query::{Expr, Func},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::LazyLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::watch};

const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Request-scale latencies in seconds: HTTP handlers and RPC calls.
const REQUEST_BUCKETS: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 150.0,
];

static START_TIME_SECONDS: LazyLock<f64> = LazyLock::new(|| {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
});

/// Parses `METRICS_ADDR`: `":9464"`, `"9464"`, `"127.0.0.1:9464"`, `"localhost:9464"`, or `"[::1]:9464"`.
pub fn parse_metrics_addr(raw: &str) -> Result<SocketAddr> {
    let text = raw.trim();
    if text.is_empty() {
        bail!("METRICS_ADDR must be [host]:port, got \"{raw}\"");
    }
    let parse_port = |port_text: &str| -> Result<u16> {
        let port = port_text
            .parse::<u16>()
            .ok()
            .filter(|port| *port >= 1)
            .with_context(|| format!("METRICS_ADDR must be [host]:port, got \"{raw}\""))?;
        Ok(port)
    };
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            parse_port(text)?,
        ));
    }
    if let Some(port_text) = text.strip_prefix(':') {
        if port_text.starts_with(':') {
            bail!("METRICS_ADDR must be [host]:port, got \"{raw}\"");
        }
        return Ok(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            parse_port(port_text)?,
        ));
    }
    if let Some(port_text) = text.strip_prefix("localhost:") {
        return Ok(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            parse_port(port_text)?,
        ));
    }
    let addr = text
        .parse::<SocketAddr>()
        .with_context(|| format!("METRICS_ADDR must be [host]:port, got \"{raw}\""))?;
    if addr.port() == 0 {
        bail!("METRICS_ADDR must be [host]:port, got \"{raw}\"");
    }
    Ok(addr)
}

pub fn install_recorder() -> Result<PrometheusHandle> {
    let _ = *START_TIME_SECONDS;
    let handle = PrometheusBuilder::new()
        .set_buckets(&REQUEST_BUCKETS)
        .context("Invalid Prometheus histogram buckets")?
        .install_recorder()
        .context("Failed to install Prometheus metrics recorder")?;
    describe_metrics();
    Ok(handle)
}

fn describe_metrics() {
    metrics::describe_counter!(
        "rillpay_http_requests_total",
        "HTTP requests by method, route template, and status."
    );
    metrics::describe_histogram!(
        "rillpay_http_request_duration_seconds",
        metrics::Unit::Seconds,
        "HTTP request latency by method and route template."
    );
    metrics::describe_counter!(
        "rillpay_rpc_requests_total",
        "Blockchain RPC requests by chain, method, and result."
    );
    metrics::describe_histogram!(
        "rillpay_rpc_request_duration_seconds",
        metrics::Unit::Seconds,
        "Blockchain RPC request latency by chain and method."
    );
    metrics::describe_counter!(
        "rillpay_rpc_quorum_failures_total",
        "Blockchain RPC quorum or corroboration failures by chain and method."
    );
    metrics::describe_gauge!(
        "rillpay_rpc_nodes",
        "Enabled blockchain RPC nodes by chain and health state."
    );
    metrics::describe_counter!("rillpay_blocks_total", "Blocks scanned by chain.");
    metrics::describe_gauge!(
        "rillpay_block_lag",
        "Estimated blocks behind chain head by chain."
    );
    metrics::describe_counter!("rillpay_scan_errors_total", "Blockchain scanner errors.");
    metrics::describe_counter!(
        "rillpay_transfers_total",
        "Recorded incoming transfers by settlement status."
    );
    metrics::describe_counter!(
        "rillpay_sweeps_total",
        "Transfers included in submitted sweep transactions."
    );
    metrics::describe_counter!(
        "rillpay_jobs_total",
        "Background job executions by consumer and final state."
    );
    metrics::describe_gauge!(
        "rillpay_jobs_ready",
        "Due background jobs waiting for a worker by consumer."
    );
    metrics::describe_gauge!(
        "rillpay_jobs_dead",
        "Dead background jobs requiring attention by consumer."
    );
    metrics::describe_gauge!(
        "rillpay_oldest_job_seconds",
        metrics::Unit::Seconds,
        "Age of the oldest ready background job by consumer."
    );
    metrics::describe_counter!(
        "rillpay_queue_errors_total",
        "Redis queue stream receive errors."
    );
}

pub async fn bind(addr: SocketAddr) -> Result<TcpListener> {
    TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind METRICS_ADDR on {addr}"))
}

pub fn metrics_router(handle: PrometheusHandle) -> Router {
    Router::new()
        .route(
            "/metrics",
            get(move || {
                let handle = handle.clone();
                async move {
                    (
                        [
                            (
                                header::CONTENT_TYPE,
                                HeaderValue::from_static(PROMETHEUS_CONTENT_TYPE),
                            ),
                            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                        ],
                        render(&handle),
                    )
                }
            }),
        )
        .layer(tower::limit::GlobalConcurrencyLimitLayer::new(16))
}

pub async fn serve(
    listener: TcpListener,
    handle: PrometheusHandle,
    mut stopped: watch::Receiver<bool>,
) {
    let router = metrics_router(handle);
    if let Err(err) = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = stopped.changed().await;
        })
        .await
    {
        tracing::error!(%err, "Metrics server failed");
    }
}

pub async fn upkeep(handle: PrometheusHandle, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        if sleep_or_stop(Duration::from_secs(5), &mut stop).await {
            break;
        }
        handle.run_upkeep();
    }
}

pub fn normalize_http_method(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}

pub async fn http_metrics(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = normalize_http_method(request.method());
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |path| path.as_str().to_owned());
    let response = next.run(request).await;
    let elapsed = started.elapsed().as_secs_f64();
    let status = response.status().as_u16().to_string();
    metrics::counter!(
        "rillpay_http_requests_total",
        "method" => method,
        "route" => route.clone(),
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        "rillpay_http_request_duration_seconds",
        "method" => method,
        "route" => route,
    )
    .record(elapsed);
    response
}

pub fn normalize_rpc_method(method: &str) -> &'static str {
    match method {
        "block_batch" => "block_batch",
        "log_batch" => "log_batch",
        "corroborate" => "corroborate",
        "eth_blockNumber" => "eth_blockNumber",
        "eth_call" => "eth_call",
        "eth_chainId" => "eth_chainId",
        "eth_estimateGas" => "eth_estimateGas",
        "eth_gasPrice" => "eth_gasPrice",
        "eth_getBalance" => "eth_getBalance",
        "eth_getBlockByNumber" => "eth_getBlockByNumber",
        "eth_getBlockReceipts" => "eth_getBlockReceipts",
        "eth_getCode" => "eth_getCode",
        "eth_getLogs" => "eth_getLogs",
        "eth_getTransactionByHash" => "eth_getTransactionByHash",
        "eth_getTransactionCount" => "eth_getTransactionCount",
        "eth_getTransactionReceipt" => "eth_getTransactionReceipt",
        "eth_sendRawTransaction" => "eth_sendRawTransaction",
        "eth_sendTransaction" => "eth_sendTransaction",
        _ => "other",
    }
}

pub fn classify_rpc_error(err: &anyhow::Error) -> &'static str {
    if let Some(req_err) = err.downcast_ref::<reqwest::Error>() {
        if req_err.status() == Some(StatusCode::TOO_MANY_REQUESTS) {
            return "rate_limited";
        }
        if req_err.is_timeout() {
            return "timeout";
        }
        return "error";
    }
    match err.to_string().as_str() {
        "RPC_ERROR" | "BLOCK_UNAVAILABLE" | "WRONG_CHAIN" => "rpc_error",
        _ => "error",
    }
}

pub fn record_rpc_request(chain: i32, method: &str, result: &'static str, elapsed: Duration) {
    let chain = chain.to_string();
    let method = normalize_rpc_method(method);
    metrics::counter!(
        "rillpay_rpc_requests_total",
        "chain" => chain.clone(),
        "method" => method,
        "result" => result,
    )
    .increment(1);
    metrics::histogram!(
        "rillpay_rpc_request_duration_seconds",
        "chain" => chain,
        "method" => method,
    )
    .record(elapsed.as_secs_f64());
}

pub fn record_rpc_quorum_failure(chain: i32, method: &str) {
    metrics::counter!(
        "rillpay_rpc_quorum_failures_total",
        "chain" => chain.to_string(),
        "method" => normalize_rpc_method(method),
    )
    .increment(1);
}

pub async fn observe_rpc_nodes(app: App, mut stop: watch::Receiver<bool>) {
    let mut reported_chains = BTreeSet::new();
    while !*stop.borrow() {
        let active: BTreeSet<i32> = app
            .networks
            .iter()
            .filter(|net| net.runtime.running())
            .map(|net| net.id)
            .collect();
        let query = if active.is_empty() {
            Ok(Vec::new())
        } else {
            rpc_nodes::Entity::find()
                .select_only()
                .column(rpc_nodes::Column::Chain)
                .column(rpc_nodes::Column::Health)
                .column_as(
                    Expr::from(Func::count(Expr::col(rpc_nodes::Column::Id))),
                    "count",
                )
                .filter(rpc_nodes::Column::Enabled.eq(true))
                .filter(rpc_nodes::Column::Removed.eq(false))
                .filter(rpc_nodes::Column::Chain.is_in(active.iter().copied()))
                .group_by(rpc_nodes::Column::Chain)
                .group_by(rpc_nodes::Column::Health)
                .into_tuple::<(i32, String, i64)>()
                .all(&app.db)
                .await
        };
        match query {
            Ok(rows) => {
                let mut counts = BTreeMap::<(i32, &str), i64>::new();
                for (chain, health, count) in rows {
                    let health = match health.as_str() {
                        "healthy" => "healthy",
                        "degraded" => "degraded",
                        "down" => "down",
                        _ => continue,
                    };
                    *counts.entry((chain, health)).or_default() += count;
                }
                for chain in active.union(&reported_chains).copied() {
                    let chain_label = chain.to_string();
                    for health in ["healthy", "degraded", "down"] {
                        let count = if active.contains(&chain) {
                            counts.get(&(chain, health)).copied().unwrap_or(0)
                        } else {
                            0
                        };
                        metrics::gauge!(
                            "rillpay_rpc_nodes",
                            "chain" => chain_label.clone(),
                            "health" => health,
                        )
                        .set(count as f64);
                    }
                }
                reported_chains = active;
            }
            Err(err) => tracing::warn!(%err, "RPC node metrics delayed"),
        }
        if sleep_or_stop(Duration::from_secs(10), &mut stop).await {
            break;
        }
    }
}

pub fn render(handle: &PrometheusHandle) -> String {
    let mut output = handle.render();
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    append_process_metrics(&mut output);
    output
}

fn append_process_metrics(output: &mut String) {
    let _ = writeln!(
        output,
        "# HELP process_start_time_seconds Start time of the process since unix epoch in seconds.\n\
         # TYPE process_start_time_seconds gauge\n\
         process_start_time_seconds {:.3}",
        *START_TIME_SECONDS
    );
    #[cfg(target_os = "linux")]
    append_linux_process_metrics(output);
}

#[cfg(target_os = "linux")]
static LINUX_CLK_TCK: LazyLock<f64> = LazyLock::new(|| {
    std::fs::read("/proc/self/auxv")
        .ok()
        .and_then(|bytes| parse_auxv_clk_tck(&bytes))
        .filter(|ticks| *ticks > 0)
        .map_or(100.0, |ticks| ticks as f64)
});

#[cfg(target_os = "linux")]
fn append_linux_process_metrics(output: &mut String) {
    if let Ok(stat) = std::fs::read_to_string("/proc/self/stat")
        && let Some(ticks) = parse_proc_stat_cpu_ticks(&stat)
    {
        let seconds = ticks as f64 / *LINUX_CLK_TCK;
        let _ = writeln!(
            output,
            "# HELP process_cpu_seconds_total Total user and system CPU time spent in seconds.\n\
             # TYPE process_cpu_seconds_total counter\n\
             process_cpu_seconds_total {seconds:.6}"
        );
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let (rss, vsize) = parse_proc_status_memory(&status);
        if let Some(bytes) = rss {
            let _ = writeln!(
                output,
                "# HELP process_resident_memory_bytes Resident memory size in bytes.\n\
                 # TYPE process_resident_memory_bytes gauge\n\
                 process_resident_memory_bytes {bytes}"
            );
        }
        if let Some(bytes) = vsize {
            let _ = writeln!(
                output,
                "# HELP process_virtual_memory_bytes Virtual memory size in bytes.\n\
                 # TYPE process_virtual_memory_bytes gauge\n\
                 process_virtual_memory_bytes {bytes}"
            );
        }
    }
    if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
        let open_fds = entries.count();
        let _ = writeln!(
            output,
            "# HELP process_open_fds Number of open file descriptors.\n\
             # TYPE process_open_fds gauge\n\
             process_open_fds {open_fds}"
        );
    }
}

/// Parses `utime + stime` ticks (fields 14 and 15) from `/proc/self/stat`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat_cpu_ticks(stat: &str) -> Option<u64> {
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    utime.checked_add(stime)
}

/// Parses `VmRSS` and `VmSize` in bytes from `/proc/self/status`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_status_memory(status: &str) -> (Option<u64>, Option<u64>) {
    let mut rss = None;
    let mut vsize = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = parse_kib_bytes(rest);
        } else if let Some(rest) = line.strip_prefix("VmSize:") {
            vsize = parse_kib_bytes(rest);
        }
    }
    (rss, vsize)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_kib_bytes(field: &str) -> Option<u64> {
    let kib = field.split_whitespace().next()?.parse::<u64>().ok()?;
    kib.checked_mul(1024)
}

/// Parses `AT_CLKTCK` (entry type 17) from `/proc/self/auxv`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_auxv_clk_tck(bytes: &[u8]) -> Option<u64> {
    const AT_CLKTCK: usize = 17;
    let word = size_of::<usize>();
    for pair in bytes.chunks_exact(word * 2) {
        let key = usize::from_ne_bytes(pair[..word].try_into().ok()?);
        let value = usize::from_ne_bytes(pair[word..].try_into().ok()?);
        if key == 0 {
            break;
        }
        if key == AT_CLKTCK {
            return u64::try_from(value).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get};
    use std::sync::OnceLock;
    use tower::ServiceExt;

    fn test_handle() -> PrometheusHandle {
        static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
        HANDLE
            .get_or_init(|| install_recorder().expect("install test recorder"))
            .clone()
    }

    #[test]
    fn parses_metrics_addr_forms_and_rejects_malformed_ones() {
        assert_eq!(
            parse_metrics_addr(":9464").unwrap(),
            "0.0.0.0:9464".parse().unwrap()
        );
        assert_eq!(
            parse_metrics_addr("9464").unwrap(),
            "0.0.0.0:9464".parse().unwrap()
        );
        assert_eq!(
            parse_metrics_addr("127.0.0.1:9464").unwrap(),
            "127.0.0.1:9464".parse().unwrap()
        );
        assert_eq!(
            parse_metrics_addr("localhost:9464").unwrap(),
            "127.0.0.1:9464".parse().unwrap()
        );
        assert_eq!(
            parse_metrics_addr("[::1]:9464").unwrap(),
            "[::1]:9464".parse().unwrap()
        );
        assert_eq!(
            parse_metrics_addr(" 172.31.251.2:9464 ").unwrap(),
            "172.31.251.2:9464".parse().unwrap()
        );
        for invalid in [
            "",
            "   ",
            ":0",
            "0",
            "127.0.0.1:0",
            ":70000",
            "127.0.0.1",
            "::1:9464",
            "host:port",
            "a b:9464",
        ] {
            assert!(
                parse_metrics_addr(invalid).is_err(),
                "expected error for {invalid:?}"
            );
        }
    }

    #[test]
    fn parses_linux_proc_metrics() {
        // Comm includes spaces and a closing parenthesis to verify rsplit_once(')').
        let stat = "42 (rillpay (main)) S 1 42 42 0 -1 4194304 100 0 0 0 125 35 0 0 20 0 4 0 1000";
        assert_eq!(parse_proc_stat_cpu_ticks(stat), Some(160));
        assert_eq!(parse_proc_stat_cpu_ticks("malformed"), None);

        let status = "Name:\trillpay\nVmSize:\t  123456 kB\nVmRSS:\t   32768 kB\nThreads:\t4\n";
        assert_eq!(
            parse_proc_status_memory(status),
            (Some(32768 * 1024), Some(123456 * 1024))
        );

        let mut auxv = Vec::new();
        for (key, value) in [(6usize, 4096usize), (17usize, 100usize), (0usize, 0usize)] {
            auxv.extend_from_slice(&key.to_ne_bytes());
            auxv.extend_from_slice(&value.to_ne_bytes());
        }
        assert_eq!(parse_auxv_clk_tck(&auxv), Some(100));
    }

    #[test]
    fn normalizes_http_and_rpc_labels() {
        assert_eq!(normalize_http_method(&Method::GET), "GET");
        assert_eq!(normalize_http_method(&Method::POST), "POST");
        assert_eq!(
            normalize_http_method(&Method::from_bytes(b"PROPFIND").unwrap()),
            "other"
        );
        assert_eq!(normalize_rpc_method("eth_getLogs"), "eth_getLogs");
        assert_eq!(normalize_rpc_method("block_batch"), "block_batch");
        assert_eq!(normalize_rpc_method("corroborate"), "corroborate");
        assert_eq!(normalize_rpc_method("debug_traceBlock"), "other");
        assert_eq!(
            classify_rpc_error(&anyhow::anyhow!("RPC_ERROR")),
            "rpc_error"
        );
        assert_eq!(
            classify_rpc_error(&anyhow::anyhow!("BLOCK_UNAVAILABLE")),
            "rpc_error"
        );
        assert_eq!(
            classify_rpc_error(&anyhow::anyhow!("WRONG_CHAIN")),
            "rpc_error"
        );
        assert_eq!(
            classify_rpc_error(&anyhow::anyhow!("NETWORK_UNAVAILABLE")),
            "error"
        );
    }

    #[tokio::test]
    async fn metrics_router_serves_only_get_and_head_metrics() {
        let handle = test_handle();
        let router = metrics_router(handle);

        let get_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(
            get_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            PROMETHEUS_CONTENT_TYPE
        );
        assert_eq!(
            get_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = axum::body::to_bytes(get_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("process_start_time_seconds "));

        let head_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(head_resp.status(), StatusCode::OK);

        let post_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_resp.status(), StatusCode::METHOD_NOT_ALLOWED);

        for other in ["/", "/health", "/api/v1/orders"] {
            let resp = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(other)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {other}");
        }
    }

    #[tokio::test]
    async fn http_and_rpc_metrics_use_bounded_labels_and_histogram_buckets() {
        let handle = test_handle();
        let app = Router::new()
            .route("/api/v1/orders/{id}", get(|| async { StatusCode::CREATED }))
            .route("/health", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(http_metrics));

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/orders/ord_secret_12345")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        let missing = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/wp-login.php")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        record_rpc_request(137, "eth_getLogs", "ok", Duration::from_millis(42));
        record_rpc_request(
            137,
            "eth_getLogs",
            "rate_limited",
            Duration::from_millis(15),
        );
        record_rpc_quorum_failure(137, "eth_call");

        let rendered = render(&handle);
        assert!(
            rendered.contains(
                r#"rillpay_http_requests_total{method="GET",route="/api/v1/orders/{id}",status="201"}"#
            ),
            "{rendered}"
        );
        assert!(
            !rendered.contains("ord_secret_12345"),
            "raw ID must never appear in metrics: {rendered}"
        );
        assert!(
            rendered.contains(
                r#"rillpay_http_requests_total{method="GET",route="unmatched",status="404"}"#
            ),
            "{rendered}"
        );
        assert!(
            !rendered.contains("wp-login.php"),
            "unmatched path must never appear in metrics: {rendered}"
        );
        assert!(
            rendered.contains(
                r#"rillpay_http_request_duration_seconds_bucket{method="GET",route="/api/v1/orders/{id}",le="0.005"}"#
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                r#"rillpay_rpc_requests_total{chain="137",method="eth_getLogs",result="ok"}"#
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                r#"rillpay_rpc_requests_total{chain="137",method="eth_getLogs",result="rate_limited"}"#
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                r#"rillpay_rpc_request_duration_seconds_bucket{chain="137",method="eth_getLogs",le="0.05"}"#
            ),
            "{rendered}"
        );
        assert!(
            rendered
                .contains(r#"rillpay_rpc_quorum_failures_total{chain="137",method="eth_call"}"#),
            "{rendered}"
        );
    }

    #[tokio::test]
    async fn dedicated_metrics_listener_serves_live_scrapes_and_shuts_down_cleanly() {
        let handle = test_handle();
        let listener = bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = watch::channel(false);
        let server = tokio::spawn(serve(listener, handle, stopped));

        record_rpc_request(8453, "eth_blockNumber", "ok", Duration::from_millis(12));

        let client = reqwest::Client::new();
        let response = client
            .get(format!("http://{addr}/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.text().await.unwrap();
        assert!(
            body.contains(
                r#"rillpay_rpc_requests_total{chain="8453",method="eth_blockNumber",result="ok"}"#
            ),
            "{body}"
        );

        let health = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::NOT_FOUND);

        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("metrics server did not shut down")
            .unwrap();
    }
}
