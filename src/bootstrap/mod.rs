pub mod context;
mod redis_config;

use crate::{
    blockchain::scanner,
    events::dispatcher,
    http,
    jobs::{self, Consumer},
    storage, sweeps,
};
use anyhow::{Context, Result, bail};
use std::{net::IpAddr, time::Duration};
use tokio::{sync::watch, task::JoinSet};

#[derive(Clone, Copy, PartialEq)]
enum Role {
    All,
    Serve,
    Scanner,
    Dispatcher,
    Webhooks,
    Sweeps,
    Pricing,
}

impl Role {
    fn parse() -> Result<Self> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            [] | ["all"] => Ok(Self::All),
            ["serve"] => Ok(Self::Serve),
            ["worker", "scanner"] => Ok(Self::Scanner),
            ["worker", "dispatcher"] => Ok(Self::Dispatcher),
            ["worker", "webhooks"] => Ok(Self::Webhooks),
            ["worker", "sweeps"] => Ok(Self::Sweeps),
            ["worker", "pricing"] => Ok(Self::Pricing),
            _ => bail!(
                "Usage: rillpay [all|serve|worker scanner|dispatcher|webhooks|sweeps|pricing|openapi]"
            ),
        }
    }

    fn includes(self, role: Self) -> bool {
        self == Self::All || self == role
    }
}

async fn shutdown() -> Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result=tokio::signal::ctrl_c()=>result?,
        _=term.recv()=>{}
    }
    Ok(())
}

pub async fn run() -> Result<()> {
    if std::env::args().skip(1).eq(["--version"]) {
        println!("rillpay {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if std::env::args().skip(1).eq(["openapi"]) {
        serde_json::to_writer(std::io::stdout().lock(), &http::documents::document())?;
        return Ok(());
    }
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .ok();
    if std::env::args().nth(1).as_deref() == Some("contracts") {
        return crate::contracts::run().await;
    }
    let role = Role::parse()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rillpay=info".into()),
        )
        .init();
    let db = storage::connect().await?;
    let app = context::build(db).await?;
    crate::blockchain::settings::refresh(&app).await?;
    let networks: Vec<_> = app.networks.iter().map(|net| net.id).collect();
    tracing::info!(live = app.networks.live, ?networks, "Networks loaded");
    if app.networks.live
        && app.executor.is_none()
        && (role.includes(Role::Serve) || role.includes(Role::Sweeps))
    {
        tracing::warn!("No executor key: payments settle, but sweeps cannot be sent");
    }
    let metrics = metrics_exporter_prometheus::PrometheusBuilder::new().install_recorder()?;
    let (stop, mut stopped) = watch::channel(false);
    let mut background = JoinSet::new();
    let mut workers = JoinSet::new();
    background.spawn(crate::blockchain::pool::metrics(app.clone()));
    background.spawn(crate::blockchain::settings::worker(app.clone()));
    if role.includes(Role::Scanner) || role.includes(Role::Sweeps) || role.includes(Role::Serve) {
        for seed in crate::blockchain::pool::seeds()? {
            if app
                .networks
                .get(seed.chain_id)
                .is_ok_and(|net| net.public_rpc)
            {
                background.spawn(crate::contracts::reserves::worker(app.clone(), seed));
            }
        }
    }
    if role.includes(Role::Scanner) {
        background.spawn(crate::blockchain::pool::discovery::worker(app.clone()));
        background.spawn(crate::blockchain::pool::worker(app.clone()));
        background.spawn(sweeps::wallets::worker(app.clone()));
        for net in app.networks.iter() {
            background.spawn(scanner::watch(app.clone(), net.id));
        }
    }
    if role.includes(Role::Dispatcher) {
        background.spawn(dispatcher::run(app.clone()));
    }
    if role.includes(Role::Webhooks) {
        workers.spawn(jobs::worker(
            app.clone(),
            Consumer::Webhooks,
            stopped.clone(),
        ));
    }
    if role.includes(Role::Sweeps) {
        let wait = std::env::var("RILLPAY_SWEEP_WAIT_SECS")
            .unwrap_or_else(|_| "300".to_owned())
            .parse::<u32>()
            .context("Invalid RILLPAY_SWEEP_WAIT_SECS")?;
        background.spawn(sweeps::schedule(app.clone()));
        background.spawn(sweeps::reconciliation::worker(app.clone()));
        workers.spawn(jobs::worker(
            app.clone(),
            Consumer::Sweeps(wait),
            stopped.clone(),
        ));
    }
    if role.includes(Role::Pricing) {
        workers.spawn(jobs::worker(
            app.clone(),
            Consumer::Pricing,
            stopped.clone(),
        ));
    }
    if role.includes(Role::Serve) {
        // With the UI embedded, Axum takes over Vite's public port.
        let default_port = if cfg!(feature = "embed-web") {
            "5173"
        } else {
            "17890"
        };
        let port = std::env::var("RILLPAY_HTTP_PORT")
            .unwrap_or_else(|_| default_port.to_owned())
            .parse::<u16>()
            .context("Invalid RILLPAY_HTTP_PORT")?;
        let host = std::env::var("RILLPAY_HTTP_HOST")
            .unwrap_or_else(|_| "127.0.0.1".to_owned())
            .parse::<IpAddr>()
            .context("Invalid RILLPAY_HTTP_HOST")?;
        let listener = tokio::net::TcpListener::bind((host, port)).await?;
        background.spawn(http::realtime::listen(app.clone()));
        background.spawn(jobs::observe(app.db.clone()));
        let router = http::router(app.clone(), metrics);
        tracing::info!(address = %listener.local_addr()?, "RillPay gateway ready");
        workers.spawn(async move {
            if let Err(err) = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = stopped.changed().await;
            })
            .await
            {
                tracing::error!(%err,"HTTP server failed");
            }
        });
    }
    tokio::select! {
        signal=shutdown()=>signal?,
        result=background.join_next(),if !background.is_empty()=>bail!("Background task stopped: {result:?}"),
        result=workers.join_next(),if !workers.is_empty()=>bail!("Worker stopped: {result:?}"),
    }
    stop.send_replace(true);
    background.shutdown().await;
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while workers.join_next().await.is_some() {}
    })
    .await;
    workers.shutdown().await;
    Ok(())
}
