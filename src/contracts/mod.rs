pub(crate) mod database;
mod deploy;
mod governance;
mod plan;
pub(crate) use plan::{Bundle, receiver_address};
pub(crate) mod reserves;
mod rpc;

use crate::networks;
use alloy::{primitives::Address, signers::local::PrivateKeySigner};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use plan::Plan;
use rpc::Rpc;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "rillpay contracts",
    bin_name = "rillpay contracts",
    about = "Deploy and verify live RillPay contracts. Keys stay on this machine."
)]
struct Args {
    #[command(subcommand)]
    command: Command,
    /// Chain slug or ID. Repeat for multiple chains.
    #[arg(long, global = true, conflicts_with = "all")]
    chain: Vec<String>,
    /// All configured chains, or all deployed chains for management.
    #[arg(long, global = true)]
    all: bool,
    /// Original Safe address, shared by every chain.
    #[arg(long, global = true)]
    owner: Option<Address>,
    /// Online sweep signer address.
    #[arg(long, global = true)]
    executor: Option<Address>,
    /// Permit a plain wallet as the registry owner.
    #[arg(long, global = true)]
    eoa_owner: bool,
    /// Output a single Safe Transaction Builder batch instead of signing.
    #[arg(long, global = true)]
    export_safe: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Predict addresses and estimate deployment costs.
    Plan,
    /// Sign with RILLPAY_DEPLOYER_KEY_FILE and resume any unfinished steps.
    Deploy,
    /// Verify runtime code, contract links, receipts and receiver predictions.
    Verify,
    /// Show the on-chain registry, wallets and executor balance.
    Status,
    /// Replace destination wallets.
    Wallets {
        #[command(subcommand)]
        action: Wallets,
    },
    /// Allow built-in assets after verifying token decimals.
    Assets {
        #[command(subcommand)]
        action: Assets,
    },
    /// Write verified public data for a separate server.
    Export {
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Verify public data against the target chains and import into PostgreSQL.
    Import { file: PathBuf },
}
#[derive(Subcommand)]
enum Wallets {
    Set {
        #[arg(long = "wallet", required = true, value_name = "ADDRESS")]
        wallets: Vec<Address>,
        #[arg(long)]
        allow_delegated: bool,
    },
}
#[derive(Subcommand)]
enum Assets {
    Sync {
        /// Allow only matching presets on each chain, e.g. USDC,USDT,USDT0,USDS,DAI.
        #[arg(long, value_delimiter = ',')]
        tokens: Vec<String>,
    },
}

fn read_key(path: &Path) -> Result<PrivateKeySigner> {
    let raw = networks::private_file(path)?;
    std::str::from_utf8(&raw)
        .ok()
        .and_then(|key| key.trim().parse().ok())
        .with_context(|| format!("Expected one hex private key in {}", path.display()))
}

fn signer(name: &str) -> Result<PrivateKeySigner> {
    read_key(Path::new(
        &env::var_os(name).with_context(|| format!("Set {name} to a private key file"))?,
    ))
}

impl Args {
    fn state(&self, dir: &Path, path: &Path, stored: Option<Bundle>) -> Result<Bundle> {
        let mut executor = self.executor;
        let key = env::var_os("RILLPAY_EXECUTOR_KEY_FILE").map(PathBuf::from);
        let default = dir.join("executor.key");
        if key.is_some() || default.try_exists()? {
            let address = read_key(key.as_deref().unwrap_or(&default))?.address();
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
            _ if stored.is_some() => stored.context("Missing deployment")?,
            _ if path.try_exists()? => Bundle::read(path)?,
            Command::Plan | Command::Deploy => Bundle {
                version: 1,
                executor: executor.context("Provide --executor or executor.key")?,
                plan: Plan::new(self.owner.context("Provide --owner")?),
                chains: BTreeMap::new(),
            },
            _ => bail!("No deployment in {}", dir.display()),
        };
        state.validate()?;
        ensure!(
            self.owner.is_none_or(|owner| owner == state.plan.owner),
            "Original owner mismatch"
        );
        ensure!(
            executor.is_none_or(|e| e == state.executor),
            "Executor differs from the first deployment"
        );
        Ok(state)
    }

    fn targets(
        &self,
        state: &Bundle,
        configured: &BTreeMap<i32, Vec<String>>,
    ) -> Result<BTreeSet<i32>> {
        let deploying = matches!(self.command, Command::Plan | Command::Deploy);
        ensure!(
            !deploying || self.all || !self.chain.is_empty(),
            "Choose --chain or --all"
        );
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
            if deploying {
                ids.extend(configured.keys().copied());
                if ids.is_empty() {
                    ids.extend(networks::CATALOG.iter().map(|n| n.chain_id));
                }
            }
        }
        ensure!(!ids.is_empty(), "No deployed chains");
        ensure!(
            !self.export_safe
                || (ids.len() == 1
                    && matches!(
                        self.command,
                        Command::Wallets { .. } | Command::Assets { .. }
                    )),
            "--export-safe requires a single chain and a configuration command"
        );
        ensure!(
            deploying || ids.iter().all(|id| state.chains.contains_key(id)),
            "Unknown deployment"
        );
        Ok(ids)
    }
}

pub async fn run() -> Result<()> {
    let args = Args::parse_from(env::args_os().skip(1));
    ensure!(
        env::var_os("RILLPAY_MODE").is_none_or(|m| m == "live"),
        "Use pnpm contracts for local Anvil mode"
    );
    let dir = PathBuf::from(
        env::var_os("RILLPAY_STATE_DIR")
            .filter(|s| !s.is_empty())
            .context("Set RILLPAY_STATE_DIR")?,
    );
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;
    let lock = fs::File::open(&dir)?;
    lock.try_lock()
        .context("Another operation holds the deployment directory")?;
    let path = dir.join("deployment.rillpay");
    let mut configured = networks::configured_endpoints()?;
    let from_db = matches!(args.command, Command::Import { .. })
        || (matches!(
            args.command,
            Command::Status | Command::Verify | Command::Export { .. }
        ) && !path.try_exists()?
            && env::var_os("DATABASE_URL").is_some());
    let stored = if from_db {
        database::stored(&dir, &mut configured).await?
    } else {
        None
    };
    let mut state = args.state(&dir, &path, stored)?;
    let ids = args.targets(&state, &configured)?;
    let signing = matches!(args.command, Command::Deploy);
    let key = signing
        .then(|| signer("RILLPAY_DEPLOYER_KEY_FILE"))
        .transpose()?;
    let mut nodes = Vec::new();
    if matches!(args.command, Command::Plan | Command::Deploy) {
        println!(
            "{}",
            serde_json::json!({"fingerprint":state.fingerprint(),"owner":state.plan.owner,"executor":state.executor,
            "contracts":state.plan.steps.iter().map(|s|(&s.name,s.address)).collect::<BTreeMap<_,_>>()})
        );
    }
    // Check every selected chain before the first transaction.
    for id in ids {
        let rpc = Rpc::select(id, configured.get(&id))
            .await
            .with_context(|| format!("Connecting to chain {id}"))?;
        if matches!(args.command, Command::Plan | Command::Deploy) {
            deploy::preflight(
                &rpc,
                &state,
                args.eoa_owner,
                key.as_ref().map(|k| k.address()),
            )
            .await?;
        }
        nodes.push(rpc);
    }
    match args.command {
        Command::Plan => {}
        Command::Deploy => {
            let key = key.context("Missing deployer")?;
            // Persist the entire selection before broadcasting. A retry with
            // --all must include chains the interrupted run never reached.
            for node in &nodes {
                if !state.chains.contains_key(&node.id) {
                    let height = node.height().await?.max(1);
                    state
                        .chains
                        .insert(node.id, state.manifest(node.id, height));
                }
            }
            plan::save(&path, &state)?;
            for node in &nodes {
                deploy::deploy(node, &mut state, &path, &key).await?;
            }
        }
        Command::Wallets {
            action:
                Wallets::Set {
                    wallets,
                    allow_delegated,
                },
        } => {
            for rpc in &nodes {
                governance::configure(
                    rpc,
                    &state,
                    governance::Change::Wallets {
                        wallets: &wallets,
                        allow_delegated,
                    },
                    args.export_safe,
                )
                .await?;
            }
        }
        Command::Assets {
            action: Assets::Sync { tokens },
        } => {
            for rpc in &nodes {
                governance::configure(
                    rpc,
                    &state,
                    governance::Change::Assets(&tokens),
                    args.export_safe,
                )
                .await?;
            }
        }
        command => {
            let handoff = matches!(command, Command::Import { .. } | Command::Export { .. });
            for rpc in &nodes {
                let mut status = deploy::verify(rpc, &state, handoff)
                    .await
                    .with_context(|| format!("Checking chain {}", rpc.id))?;
                status["executor_balance_wei"] =
                    rpc.balance(state.executor).await?.to_string().into();
                println!("{status}");
            }
            match command {
                Command::Export { output } => {
                    ensure!(!output.try_exists()?, "Choose a new export path");
                    state
                        .chains
                        .retain(|id, _| nodes.iter().any(|rpc| rpc.id == *id));
                    plan::save(&output, &state)?;
                    println!("Exported {} ({})", output.display(), state.fingerprint());
                }
                Command::Import { .. } => {
                    database::store(&dir, &state, &nodes).await?;
                    println!(
                        "Imported {} verified chains ({})",
                        nodes.len(),
                        state.fingerprint()
                    );
                }
                _ => {}
            }
        }
    }
    Ok(())
}
