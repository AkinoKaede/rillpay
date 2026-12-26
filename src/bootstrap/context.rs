use super::{config::Config, redis_config::RedisClients};
use crate::{auth, field, networks, storage as db};
use alloy::{primitives::Address, signers::local::PrivateKeySigner};
use anyhow::{Context, Result, ensure};
use casbin::Enforcer;
use redis::aio::ConnectionManager;
use sea_orm::DatabaseConnection;
use std::{path::Path, sync::Arc, time::Duration};
use webauthn_rs::prelude::{Webauthn, WebauthnBuilder};
pub type App = Arc<Services>;
pub struct Services {
    pub origin: String,
    pub(crate) receiver_filter: crate::blockchain::receiver_filter::ReceiverFilter,
    pub rpc_metrics: crate::blockchain::pool::RpcMetrics,
    pub(crate) settings_refresh: tokio::sync::Mutex<()>,
    pub queue: ConnectionManager,
    pub changes: tokio::sync::broadcast::Sender<crate::http::realtime::Change>,
    pub db: DatabaseConnection,
    pub auth: ConnectionManager,
    pub limits: ConnectionManager,
    pub cache: ConnectionManager,
    pub rpc_key: ring::aead::LessSafeKey,
    pub http: reqwest::Client,
    pub networks: networks::Networks,
    pub deployment: Option<crate::contracts::Bundle>,
    /// Signs sweeps on live networks. Local Anvil accounts are unlocked in the node.
    pub executor: Option<PrivateKeySigner>,
    pub opaque: opaque_ke::ServerSetup<auth::Suite>,
    pub webauthn: Webauthn,
    pub policy: Enforcer,
    pub captcha: Option<auth::turnstile::Turnstile>,
}

// Only roles that submit sweeps need the key, so a missing default file is allowed.
fn executor(
    state_dir: &Path,
    configured: Option<&Path>,
    networks: &networks::Networks,
) -> Result<Option<PrivateKeySigner>> {
    let required = configured.is_some();
    let path = configured.map_or_else(|| state_dir.join("executor.key"), Path::to_path_buf);
    if !required && !path.exists() {
        return Ok(None);
    }
    let key = String::from_utf8(networks::private_file(&path)?)
        .ok()
        .and_then(|raw| raw.trim().parse::<PrivateKeySigner>().ok())
        .with_context(|| format!("{} must hold one hex private key", path.display()))?;
    let expected: Address = field(networks.shared()?, "executor")?.parse()?;
    ensure!(
        key.address() == expected,
        "{} is the key of {}, but the deployment uses executor {expected}",
        path.display(),
        key.address()
    );
    Ok(Some(key))
}

#[cfg(test)]
pub async fn build(db: DatabaseConnection) -> Result<App> {
    let config = Config::load()?;
    build_with_config(db, &config).await
}

pub async fn build_with_config(db: DatabaseConnection, config: &Config) -> Result<App> {
    let (deployment, networks) = if config.live {
        let (bundle, networks) = crate::contracts::database::live(&db, &config.state_dir).await?;
        (Some(bundle), networks)
    } else {
        (None, networks::load_local(&config.state_dir)?)
    };
    let executor = if config.live {
        executor(
            &config.state_dir,
            config.executor_key_file.as_deref(),
            &networks,
        )?
    } else {
        None
    };
    let redis = RedisClients::load(|key| std::env::var(key))?;
    let webauthn = WebauthnBuilder::new(&config.hostname, &config.origin)?
        .rp_name("RillPay")
        .build()?;
    db::init(&db, &networks).await?;
    Ok(Arc::new(Services {
        origin: config.origin.origin().ascii_serialization(),
        receiver_filter: crate::blockchain::receiver_filter::ReceiverFilter::default(),
        rpc_metrics: crate::blockchain::pool::RpcMetrics::default(),
        settings_refresh: tokio::sync::Mutex::new(()),
        changes: tokio::sync::broadcast::channel(1024).0,
        queue: redis.queue.get_connection_manager().await?,
        db,
        networks,
        deployment,
        executor,
        rpc_key: crate::blockchain::pool::key(&config.state_dir.join("rpc.key"))?,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        auth: redis.auth.get_connection_manager().await?,
        limits: redis.limits.get_connection_manager().await?,
        cache: redis.cache.get_connection_manager().await?,
        opaque: auth::setup(&config.state_dir.join("opaque"))?,
        webauthn,
        policy: auth::policy().await?,
        captcha: auth::turnstile::Turnstile::from_env(&config.hostname)?,
    }))
}
