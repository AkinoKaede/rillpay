use super::redis_config::RedisClients;
use crate::{auth, field, networks, storage as db};
use alloy::{primitives::Address, signers::local::PrivateKeySigner};
use anyhow::{Context, Result, bail, ensure};
use casbin::Enforcer;
use redis::aio::ConnectionManager;
use sea_orm::DatabaseConnection;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use webauthn_rs::prelude::{Webauthn, WebauthnBuilder};
pub type App = Arc<Services>;
pub struct Services {
    pub origin: String,
    pub(crate) receiver_filter: crate::blockchain::receiver_filter::ReceiverFilter,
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

/// Real networks are the default. Test networks must be asked for by name, so a
/// missing variable can never turn a production gateway into a simulated one.
fn live_mode(mode: Option<&str>) -> Result<bool> {
    match mode {
        None | Some("live") => Ok(true),
        Some("local") => Ok(false),
        Some(_) => bail!("RILLPAY_MODE must be live or local"),
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

// Only roles that submit sweeps need the key, so a missing default file is allowed.
fn executor(state_dir: &Path, networks: &networks::Networks) -> Result<Option<PrivateKeySigner>> {
    let configured = variable("RILLPAY_EXECUTOR_KEY_FILE").map(PathBuf::from);
    let required = configured.is_some();
    let path = configured.unwrap_or_else(|| state_dir.join("executor.key"));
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

fn public_origin(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).context("Invalid RILLPAY_ORIGIN")?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.domain().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "RILLPAY_ORIGIN must be an HTTP or HTTPS origin with a DNS hostname"
    );
    Ok(url)
}

pub async fn build(db: DatabaseConnection) -> Result<App> {
    let live = live_mode(variable("RILLPAY_MODE").as_deref())?;
    let setting = |name: &str, local: &str| match variable(name) {
        Some(value) => Ok(value),
        None if live => bail!("{name} is required. For test networks, set RILLPAY_MODE=local"),
        None => Ok(local.to_owned()),
    };
    let state_dir = PathBuf::from(setting("RILLPAY_STATE_DIR", ".local/devnet")?);
    let origin = public_origin(&setting("RILLPAY_ORIGIN", "http://localhost:5173")?)?;
    let hostname = origin.host_str().context("Invalid RILLPAY_ORIGIN")?;
    if live {
        ensure!(
            origin.scheme() == "https" || hostname == "localhost",
            "RILLPAY_ORIGIN must use https"
        );
        for name in ["RILLPAY_TEST_INSTANCE", "RILLPAY_MINE_PENDING"] {
            ensure!(variable(name).is_none(), "{name} needs RILLPAY_MODE=local");
        }
    }
    let (deployment, networks) = if live {
        let (bundle, networks) = crate::contracts::database::live(&db, &state_dir).await?;
        (Some(bundle), networks)
    } else {
        (None, networks::load_local(&state_dir)?)
    };
    let executor = if live {
        executor(&state_dir, &networks)?
    } else {
        None
    };
    let redis = RedisClients::load(|key| std::env::var(key))?;
    let webauthn = WebauthnBuilder::new(hostname, &origin)?
        .rp_name("RillPay")
        .build()?;
    db::init(&db, &networks).await?;
    networks.activate();
    Ok(Arc::new(Services {
        origin: origin.origin().ascii_serialization(),
        receiver_filter: crate::blockchain::receiver_filter::ReceiverFilter::default(),
        changes: tokio::sync::broadcast::channel(1024).0,
        queue: redis.queue.get_connection_manager().await?,
        db,
        networks,
        deployment,
        executor,
        rpc_key: crate::blockchain::pool::key(&state_dir.join("rpc.key"))?,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        auth: redis.auth.get_connection_manager().await?,
        limits: redis.limits.get_connection_manager().await?,
        cache: redis.cache.get_connection_manager().await?,
        opaque: auth::setup(&state_dir.join("opaque"))?,
        webauthn,
        policy: auth::policy().await?,
        captcha: auth::turnstile::Turnstile::from_env(hostname)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_networks_are_the_default() {
        assert!(live_mode(None).unwrap());
        assert!(live_mode(Some("live")).unwrap());
        assert!(!live_mode(Some("local")).unwrap());
        assert!(live_mode(Some("Local")).is_err());
    }

    #[test]
    fn public_origin_is_canonical_and_has_no_path_or_credentials() {
        let url = public_origin("https://Pay.Example:8443/").unwrap();
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://pay.example:8443"
        );
        for invalid in [
            "file:///tmp",
            "https://user@pay.example",
            "https://pay.example/a",
            "https://pay.example/?q=1",
            "https://pay.example/#x",
        ] {
            assert!(public_origin(invalid).is_err());
        }
    }
}
