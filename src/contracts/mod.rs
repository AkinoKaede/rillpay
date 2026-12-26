pub(crate) mod database;
mod plan;
pub(crate) use plan::{Bundle, receiver_address};
pub(crate) mod reserves;
mod rpc;
mod verify;

use crate::networks;
use alloy::{primitives::Address, signers::local::PrivateKeySigner};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use rpc::Rpc;
use std::{
    collections::BTreeSet,
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "rillpay contracts",
    bin_name = "rillpay contracts",
    about = "Verify live RillPay contract deployments and import them into PostgreSQL. For deploying, upgrading and governing contracts, use Foundry scripts under contracts/script/."
)]
struct Args {
    #[command(subcommand)]
    command: Command,
    /// Chain slug or ID. Repeat for multiple chains.
    #[arg(long, global = true, conflicts_with = "all")]
    chain: Vec<String>,
    /// All chains in the handoff file or database deployment.
    #[arg(long, global = true)]
    all: bool,
    /// Expected original Safe address, shared by every chain.
    #[arg(long, global = true)]
    owner: Option<Address>,
    /// Expected online sweep signer address.
    #[arg(long, global = true)]
    executor: Option<Address>,
}

#[derive(Subcommand)]
enum Command {
    /// Verify runtime code, contract links, receipts and receiver predictions.
    Verify {
        /// Optional handoff JSON file (defaults to PostgreSQL when DATABASE_URL is set).
        #[arg(short, long)]
        file: Option<PathBuf>,
    },
    /// Show the verified on-chain registry, wallets and executor balance.
    Status {
        /// Optional handoff JSON file (defaults to PostgreSQL when DATABASE_URL is set).
        #[arg(short, long)]
        file: Option<PathBuf>,
    },
    /// Verify a Foundry/handoff JSON file against the target chains and import into PostgreSQL.
    Import { file: PathBuf },
}

fn read_key(path: &Path) -> Result<PrivateKeySigner> {
    let raw = networks::private_file(path)?;
    std::str::from_utf8(&raw)
        .ok()
        .and_then(|key| key.trim().parse().ok())
        .with_context(|| format!("Expected one hex private key in {}", path.display()))
}

impl Args {
    fn file(&self) -> Option<&Path> {
        match &self.command {
            Command::Import { file } => Some(file.as_path()),
            Command::Verify { file } | Command::Status { file } => file.as_deref(),
        }
    }

    fn state(&self, dir: Option<&Path>, stored: Option<Bundle>) -> Result<Bundle> {
        let mut executor = self.executor;
        let key = env::var_os("RILLPAY_EXECUTOR_KEY_FILE").map(PathBuf::from);
        let default = dir.map(|d| d.join("executor.key"));
        let path = if let Some(key) = key.as_deref() {
            Some(key)
        } else if let Some(default) = default.as_deref()
            && default.try_exists()?
        {
            Some(default)
        } else {
            None
        };
        if let Some(path) = path {
            let address = read_key(path)?.address();
            ensure!(
                executor.is_none_or(|e| e == address),
                "Executor key mismatch"
            );
            executor = Some(address);
        }
        let state = match &self.command {
            Command::Import { file } => {
                let data = Bundle::read(file)?;
                if let Some(existing) = stored {
                    ensure!(
                        existing.fingerprint() == data.fingerprint(),
                        "Deployment differs from the production database"
                    );
                }
                data
            }
            _ => {
                if let Some(file) = self.file() {
                    Bundle::read(file)?
                } else if let Some(existing) = stored {
                    existing
                } else if let Some(legacy) = dir.map(|d| d.join("deployment.rillpay"))
                    && legacy.try_exists()?
                {
                    Bundle::read(&legacy)?
                } else {
                    bail!("No deployment found. Import a verified handoff or pass --file <HANDOFF>")
                }
            }
        };
        state.validate()?;
        ensure!(
            self.owner.is_none_or(|owner| owner == state.plan.owner),
            "Original owner mismatch"
        );
        ensure!(
            executor.is_none_or(|e| e == state.executor),
            "Executor differs from the deployment"
        );
        Ok(state)
    }

    fn targets(&self, state: &Bundle) -> Result<BTreeSet<i32>> {
        let mut ids = BTreeSet::new();
        for name in &self.chain {
            let net = networks::CATALOG
                .iter()
                .find(|net| net.slug == *name || net.chain_id.to_string() == *name)
                .with_context(|| format!("Unknown chain {name}"))?;
            ids.insert(net.chain_id);
        }
        if ids.is_empty() {
            ids.extend(state.chains.keys().copied());
        }
        ensure!(!ids.is_empty(), "No deployed chains");
        ensure!(
            ids.iter().all(|id| state.chains.contains_key(id)),
            "Unknown deployment"
        );
        Ok(ids)
    }
}

pub async fn run() -> Result<()> {
    let args = Args::parse_from(env::args_os().skip(1));
    ensure!(
        env::var("RILLPAY_MODE").unwrap_or_else(|_| "live".into()) == "live",
        "rillpay contracts only operates on live deployments. For local Anvil devnets, use Foundry scripts under contracts/script/."
    );
    let from_db = matches!(args.command, Command::Import { .. })
        || (args.file().is_none() && env::var_os("DATABASE_URL").is_some());
    let dir = env::var_os("RILLPAY_STATE_DIR").map(PathBuf::from);
    if from_db || args.file().is_none() {
        ensure!(dir.is_some(), "Set RILLPAY_STATE_DIR");
    }
    let _lock = if let Some(dir) = &dir {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)?;
        let lock = fs::File::open(dir)?;
        lock.try_lock()
            .context("Another operation holds the deployment directory")?;
        Some(lock)
    } else {
        None
    };

    let mut configured = networks::configured_endpoints()?;
    let stored = if from_db {
        let dir = dir.as_deref().context("Set RILLPAY_STATE_DIR")?;
        database::stored(dir, &mut configured).await?
    } else {
        None
    };
    let state = args.state(dir.as_deref(), stored)?;
    let ids = args.targets(&state)?;

    let mut nodes = Vec::new();
    for id in ids {
        let rpc = Rpc::select(id, configured.get(&id))
            .await
            .with_context(|| format!("Connecting to chain {id}"))?;
        nodes.push(rpc);
    }

    let handoff = matches!(args.command, Command::Import { .. });
    for rpc in &nodes {
        let mut status = verify::verify(rpc, &state, handoff)
            .await
            .with_context(|| format!("Checking chain {}", rpc.id))?;
        status["executor_balance_wei"] = rpc.balance(state.executor).await?.to_string().into();
        println!("{status}");
    }
    if matches!(args.command, Command::Import { .. }) {
        let dir = dir.as_deref().context("Set RILLPAY_STATE_DIR")?;
        database::store(dir, &state, &nodes).await?;
        eprintln!(
            "Imported {} verified chains ({})",
            nodes.len(),
            state.fingerprint()
        );
    }
    Ok(())
}
