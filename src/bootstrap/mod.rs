mod config;
pub mod context;
mod keystore;
mod redis_config;
pub(crate) mod signer;

use crate::{
    blockchain::scanner,
    events::dispatcher,
    http,
    jobs::{self, Consumer},
    storage, sweeps,
};
use anyhow::{Result, bail};
use config::{Cli, Command, Config, Role};
use std::time::Duration;
use tokio::{sync::watch, task::JoinSet};

async fn shutdown() -> Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        _ = term.recv() => {}
    }
    Ok(())
}

pub async fn run() -> Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .ok();
    if std::env::args().nth(1).as_deref() == Some("contracts") {
        return crate::contracts::run().await;
    }
    let cli = Cli::parse_env();
    let role = match cli.command {
        None | Some(Command::All) => Role::All,
        Some(Command::Serve) => Role::Serve,
        Some(Command::Worker { kind }) => kind.into(),
        Some(Command::Openapi) => {
            serde_json::to_writer(std::io::stdout().lock(), &http::documents::document())?;
            return Ok(());
        }
        Some(Command::Keystore(command)) => return keystore::run(command),
        Some(Command::Contracts) => return crate::contracts::run().await,
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rillpay=info".into()),
        )
        .init();
    let config = Config::load()?;
    let metrics_listener = match config.metrics_addr {
        Some(addr) => Some(crate::observability::bind(addr).await?),
        None => None,
    };
    let db = storage::connect().await?;
    let app = context::build_with_config(db, &config).await?;
    crate::blockchain::settings::refresh(&app).await?;
    let networks: Vec<_> = app.networks.iter().map(|net| net.id).collect();
    tracing::info!(live = app.networks.live, ?networks, "Networks loaded");
    if app.networks.live
        && app.executor.is_none()
        && (role.includes(Role::Serve) || role.includes(Role::Sweeps))
    {
        tracing::warn!("No executor key: payments settle, but sweeps cannot be sent");
    }
    let metrics_enabled = metrics_listener.is_some();
    let (stop, mut stopped) = watch::channel(false);
    let mut background = JoinSet::new();
    let mut workers = JoinSet::new();
    if let Some(listener) = metrics_listener {
        let handle = crate::observability::install_recorder()?;
        tracing::info!(address = %listener.local_addr()?, "Metrics server ready");
        background.spawn(crate::observability::upkeep(
            handle.clone(),
            stopped.clone(),
        ));
        workers.spawn(crate::observability::serve(
            listener,
            handle,
            stopped.clone(),
        ));
    }
    background.spawn(crate::blockchain::pool::metrics(
        app.clone(),
        stopped.clone(),
    ));
    background.spawn(crate::blockchain::settings::worker(
        app.clone(),
        stopped.clone(),
    ));
    if role.includes(Role::Scanner) || role.includes(Role::Sweeps) || role.includes(Role::Serve) {
        for seed in crate::blockchain::pool::seeds()? {
            if app
                .networks
                .get(seed.chain_id)
                .is_ok_and(|net| net.public_rpc)
            {
                background.spawn(crate::contracts::reserves::worker(
                    app.clone(),
                    seed,
                    stopped.clone(),
                ));
            }
        }
    }
    if role.includes(Role::Scanner) {
        background.spawn(crate::blockchain::pool::discovery::worker(
            app.clone(),
            stopped.clone(),
        ));
        background.spawn(crate::blockchain::pool::worker(
            app.clone(),
            stopped.clone(),
        ));
        background.spawn(sweeps::wallets::worker(app.clone(), stopped.clone()));
        for net in app.networks.iter() {
            background.spawn(scanner::watch(app.clone(), net.id, stopped.clone()));
        }
    }
    if role.includes(Role::Dispatcher) {
        background.spawn(dispatcher::run(app.clone(), stopped.clone()));
    }
    if role.includes(Role::Webhooks) {
        workers.spawn(jobs::worker(
            app.clone(),
            Consumer::Webhooks,
            stopped.clone(),
        ));
    }
    if role.includes(Role::Sweeps) {
        background.spawn(sweeps::schedule(app.clone(), stopped.clone()));
        background.spawn(sweeps::reconciliation::worker(app.clone(), stopped.clone()));
        workers.spawn(jobs::worker(
            app.clone(),
            Consumer::Sweeps(config.sweep_wait_secs),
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
        let listener = tokio::net::TcpListener::bind((config.http_host, config.http_port)).await?;
        background.spawn(http::realtime::listen(app.clone(), stopped.clone()));
        if metrics_enabled {
            background.spawn(jobs::observe(app.db.clone(), stopped.clone()));
            background.spawn(crate::observability::observe_rpc_nodes(
                app.clone(),
                stopped.clone(),
            ));
        }
        let router = http::router(app.clone());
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
                tracing::error!(%err, "HTTP server failed");
            }
        });
    }
    tokio::select! {
        signal = shutdown() => signal?,
        result = background.join_next(), if !background.is_empty() => bail!("Background task stopped: {result:?}"),
        result = workers.join_next(), if !workers.is_empty() => bail!("Worker stopped: {result:?}"),
    }
    stop.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while workers.join_next().await.is_some() {}
        while background.join_next().await.is_some() {}
    })
    .await;
    background.shutdown().await;
    workers.shutdown().await;
    Ok(())
}
