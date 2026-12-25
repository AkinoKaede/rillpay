use super::{
    deploy::{delegated, verify},
    plan::Bundle,
    rpc::Rpc,
    signer,
};
use crate::chain;
use alloy::{
    primitives::{Address, Bytes},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;

sol! {
    function setAsset(address token,bool enabled);
}

async fn destinations(
    rpc: &Rpc,
    state: &Bundle,
    implementations: [Address; 2],
    wallets: &[Address],
    allow_delegated: bool,
) -> Result<Vec<Bytes>> {
    ensure!((1..=32).contains(&wallets.len()), "Provide 1 to 32 wallets");
    ensure!(
        wallets
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == wallets.len(),
        "Duplicate destination"
    );
    let plan = &state.plan;
    for &wallet in wallets {
        ensure!(
            wallet != plan.implementation()
                && !implementations.contains(&wallet)
                && !plan.steps.iter().any(|step| step.address == wallet)
                && rpc
                    .call(plan.registry, chain::validDestinationCall { wallet })
                    .await?,
            "Invalid treasury destination {wallet} on {}",
            rpc.id
        );
        ensure!(
            allow_delegated || !delegated(&rpc.code(wallet).await?),
            "Wallet {wallet} has delegated code on {}. Check it before using --allow-delegated",
            rpc.id
        );
    }
    Ok(vec![
        chain::setWalletsCall {
            wallets: wallets.to_vec(),
        }
        .abi_encode()
        .into(),
    ])
}

#[derive(Deserialize)]
struct Presets {
    assets: Vec<Token>,
}
#[derive(Deserialize)]
struct Token {
    chain_id: i32,
    contract: Option<Address>,
    decimals: u8,
    symbol: String,
}

async fn assets(rpc: &Rpc, registry: Address, tokens: &[String]) -> Result<Vec<Bytes>> {
    let presets: Presets = serde_json::from_str(include_str!("../../resources/asset-seeds.json"))?;
    for token in tokens {
        ensure!(
            presets
                .assets
                .iter()
                .any(|a| a.symbol.eq_ignore_ascii_case(token)),
            "Unknown preset {token}"
        );
    }
    let mut calls = Vec::new();
    let mut matched = false;
    for asset in presets.assets.into_iter().filter(|a| a.chain_id == rpc.id) {
        if !tokens.is_empty()
            && !tokens
                .iter()
                .any(|token| asset.symbol.eq_ignore_ascii_case(token))
        {
            continue;
        }
        matched = true;
        let token = asset.contract.unwrap_or_default();
        if asset.contract.is_some() {
            ensure!(
                rpc.call(token, chain::decimalsCall {}).await? == asset.decimals,
                "Unexpected decimals for {} on {}",
                asset.symbol,
                rpc.id
            );
        }
        if !rpc
            .call(registry, chain::allowedAssetsCall { token })
            .await?
        {
            calls.push(
                setAssetCall {
                    token,
                    enabled: true,
                }
                .abi_encode()
                .into(),
            );
        }
    }
    ensure!(matched, "No matching presets on {}", rpc.id);
    Ok(calls)
}

pub enum Change<'a> {
    Wallets {
        wallets: &'a [Address],
        allow_delegated: bool,
    },
    Assets(&'a [String]),
}

pub async fn configure(rpc: &Rpc, state: &Bundle, change: Change<'_>, safe: bool) -> Result<()> {
    let status = verify(rpc, state, false).await?;
    let to = state.plan.registry;
    let owner: Address = serde_json::from_value(status["owner"].clone())?;
    let calls = match change {
        Change::Wallets {
            wallets: rows,
            allow_delegated,
        } => {
            let implementations = [
                serde_json::from_value(status["registry_implementation"].clone())?,
                serde_json::from_value(status["factory_implementation"].clone())?,
            ];
            let mut calls =
                destinations(rpc, state, implementations, rows, allow_delegated).await?;
            if status["wallets"] == json!(rows) {
                calls.clear();
            }
            calls
        }
        Change::Assets(tokens) => assets(rpc, to, tokens).await?,
    };
    let mut transactions = Vec::new();
    for data in &calls {
        rpc.request(
            "eth_call",
            json!([{"from":owner,"to":to,"data":data},"latest"]),
        )
        .await
        .with_context(|| format!("Owner simulation on {}", rpc.id))?;
        transactions.push(json!({"to":to,"value":"0","data":data,"contractMethod":null,"contractInputsValues":null}));
    }
    if safe {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "version":"1.0","chainId":rpc.id.to_string(),"createdAt":chrono::Utc::now().timestamp_millis(),
                "meta":{"name":"RillPay","createdFromSafeAddress":owner},"transactions":transactions
            }))?
        );
    } else if !calls.is_empty() {
        let key = signer("RILLPAY_OWNER_KEY_FILE")?;
        ensure!(
            key.address() == owner,
            "Wrong owner key. For a Safe use --export-safe"
        );
        for data in calls {
            let raw = rpc.signed(&key, to, &data).await?;
            let hash = rpc.broadcast(raw).await?;
            rpc.wait(hash).await?;
        }
    }
    Ok(())
}
