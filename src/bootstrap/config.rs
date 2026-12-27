use super::signer::KmsSpec;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    All,
    Serve,
    Scanner,
    Dispatcher,
    Webhooks,
    Sweeps,
    Pricing,
}

impl Role {
    pub const fn includes(self, role: Self) -> bool {
        matches!(self, Self::All) || self as u8 == role as u8
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum WorkerKind {
    Scanner,
    Dispatcher,
    Webhooks,
    Sweeps,
    Pricing,
}

impl From<WorkerKind> for Role {
    fn from(kind: WorkerKind) -> Self {
        match kind {
            WorkerKind::Scanner => Self::Scanner,
            WorkerKind::Dispatcher => Self::Dispatcher,
            WorkerKind::Webhooks => Self::Webhooks,
            WorkerKind::Sweeps => Self::Sweeps,
            WorkerKind::Pricing => Self::Pricing,
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "rillpay", version = env!("CARGO_PKG_VERSION"))]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the HTTP server and all background workers.
    All,
    /// Run only the HTTP server and realtime SSE listener.
    Serve,
    /// Run one background worker role.
    Worker { kind: WorkerKind },
    /// Print the Application API OpenAPI specification as JSON.
    Openapi,
    /// Verify and import RillPay contract deployments into PostgreSQL.
    Contracts,
}

impl Cli {
    pub fn parse_env() -> Self {
        Self::parse()
    }
}

/// Validated gateway configuration loaded once at startup from the environment.
#[derive(Debug, Clone)]
pub struct Config {
    pub live: bool,
    pub state_dir: PathBuf,
    pub origin: url::Url,
    pub hostname: String,
    pub executor_key_file: Option<PathBuf>,
    pub executor_kms: Option<KmsSpec>,
    pub http_host: IpAddr,
    pub http_port: u16,
    pub metrics_addr: Option<SocketAddr>,
    pub sweep_wait_secs: u32,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Real networks are the default. Test networks must be asked for by name, so a
/// missing variable can never turn a production gateway into a simulated one.
pub(crate) fn live_mode(mode: Option<&str>) -> Result<bool> {
    match mode {
        None | Some("live") => Ok(true),
        Some("local") => Ok(false),
        Some(_) => bail!("RILLPAY_MODE must be live or local"),
    }
}

pub(crate) fn public_origin(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).context("Invalid RILLPAY_ORIGIN")?;
    ensure!(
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

impl Config {
    pub fn load() -> Result<Self> {
        let live = live_mode(variable("RILLPAY_MODE").as_deref())?;
        let setting = |name: &str, local: &str| match variable(name) {
            Some(value) => Ok(value),
            None if live => bail!("{name} is required. For test networks, set RILLPAY_MODE=local"),
            None => Ok(local.to_owned()),
        };
        let state_dir = PathBuf::from(setting("RILLPAY_STATE_DIR", ".local/devnet")?);
        let origin = public_origin(&setting("RILLPAY_ORIGIN", "http://localhost:5173")?)?;
        let hostname = origin
            .host_str()
            .context("Invalid RILLPAY_ORIGIN")?
            .to_owned();
        if live {
            ensure!(
                origin.scheme() == "https" || hostname == "localhost",
                "RILLPAY_ORIGIN must use https"
            );
            for name in ["RILLPAY_TEST_INSTANCE", "RILLPAY_MINE_PENDING"] {
                ensure!(variable(name).is_none(), "{name} needs RILLPAY_MODE=local");
            }
        }
        // With the UI embedded, Axum takes over Vite's public port.
        let default_port = if cfg!(feature = "embed-web") {
            "5173"
        } else {
            "17890"
        };
        let http_port = variable("RILLPAY_HTTP_PORT")
            .unwrap_or_else(|| default_port.to_owned())
            .parse::<u16>()
            .context("Invalid RILLPAY_HTTP_PORT")?;
        let http_host = variable("RILLPAY_HTTP_HOST")
            .unwrap_or_else(|| "127.0.0.1".to_owned())
            .parse::<IpAddr>()
            .context("Invalid RILLPAY_HTTP_HOST")?;
        let metrics_addr = variable("METRICS_ADDR")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(|value| crate::observability::parse_metrics_addr(&value))
            .transpose()?;
        let sweep_wait_secs = variable("RILLPAY_SWEEP_WAIT_SECS")
            .unwrap_or_else(|| "300".to_owned())
            .parse::<u32>()
            .context("Invalid RILLPAY_SWEEP_WAIT_SECS")?;
        let executor_key_file = variable("RILLPAY_EXECUTOR_KEY_FILE").map(PathBuf::from);
        let executor_kms = variable("RILLPAY_EXECUTOR_KMS")
            .as_deref()
            .map(KmsSpec::parse)
            .transpose()?;
        ensure!(
            executor_key_file.is_none() || executor_kms.is_none(),
            "Set either RILLPAY_EXECUTOR_KEY_FILE or RILLPAY_EXECUTOR_KMS, not both"
        );
        Ok(Self {
            live,
            state_dir,
            origin,
            hostname,
            executor_key_file,
            executor_kms,
            http_host,
            http_port,
            metrics_addr,
            sweep_wait_secs,
        })
    }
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

    #[test]
    fn cli_parses_all_roles_and_commands() {
        let cli = Cli::try_parse_from(["rillpay"]).unwrap();
        assert!(cli.command.is_none());
        let cli = Cli::try_parse_from(["rillpay", "worker", "scanner"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Worker {
                kind: WorkerKind::Scanner
            })
        ));
        let cli = Cli::try_parse_from(["rillpay", "openapi"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Openapi)));
    }
}
