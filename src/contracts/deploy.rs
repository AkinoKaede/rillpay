use super::{
    plan::{Bundle, CREATE2, IMPLEMENTATION_SLOT, Step, save},
    rpc::Rpc,
};
use crate::chain;
use alloy::{
    primitives::{Address, B256, Bytes, keccak256},
    signers::local::PrivateKeySigner,
    sol,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

sol! {
    function owner() external view returns (address);
    function paused() external view returns (bool);
    function registry() external view returns (address);
    function deployer() external view returns (address);
    function implementation() external view returns (address);
}

pub fn delegated(code: &[u8]) -> bool {
    code.starts_with(&[0xef, 0x01, 0x00])
}

fn calldata(step: &Step) -> Bytes {
    [B256::ZERO.as_slice(), step.data.as_ref()].concat().into()
}

async fn current_owner(rpc: &Rpc, state: &Bundle) -> Result<Address> {
    let owner = rpc.call(state.plan.registry, ownerCall {}).await?;
    ensure!(
        !owner.is_zero() && owner != state.executor && !delegated(&rpc.code(owner).await?),
        "Invalid, delegated or executor registry owner on {}",
        rpc.id
    );
    Ok(owner)
}

async fn verify_implementation(
    rpc: &Rpc,
    state: &Bundle,
    proxy: Address,
    name: &str,
) -> Result<Address> {
    let slot: B256 = serde_json::from_value(
        rpc.request(
            "eth_getStorageAt",
            json!([proxy, IMPLEMENTATION_SLOT, "latest"]),
        )
        .await?,
    )?;
    let logic = Address::from_word(slot);
    state
        .plan
        .check_code(name, logic, &rpc.code(logic).await?)?;
    Ok(logic)
}

pub async fn preflight(
    rpc: &Rpc,
    state: &Bundle,
    eoa: bool,
    sender: Option<Address>,
) -> Result<()> {
    let plan = &state.plan;
    let registry = rpc.code(plan.registry).await?;
    let authority = if registry.is_empty() {
        plan.owner
    } else {
        plan.check_code("RegistryProxy", plan.registry, &registry)?;
        verify_implementation(rpc, state, plan.registry, "WalletRegistry").await?;
        current_owner(rpc, state).await?
    };
    let owner = rpc.code(authority).await?;
    ensure!(
        !delegated(&owner) && (eoa || !owner.is_empty()),
        "Check Safe on {} or explicitly use --eoa-owner for a plain wallet",
        rpc.id
    );
    // Exercise TSTORE/TLOAD in a throwaway creation call. ReceiverDeployer uses
    // transient storage even though its constructor can run without it.
    let probe = rpc
        .request(
            "eth_call",
            json!([{"data":"0x60015f5d5f5c5f5260205ff3"},"latest"]),
        )
        .await?;
    ensure!(
        probe == json!(B256::with_last_byte(1)),
        "Chain {} lacks transient storage",
        rpc.id
    );
    let mut gas = alloy::primitives::U256::ZERO;
    let mut missing = vec![];
    for step in &plan.steps {
        let code = rpc.code(step.address).await?;
        if code.is_empty() {
            missing.push(&step.name);
            // The proxy needs a live implementation to run its initializer.
            if matches!(step.name.as_str(), "RegistryProxy" | "RillProxy") && missing.len() > 1 {
                gas += alloy::primitives::U256::from(350_000);
            } else {
                gas += rpc
                    .estimate(sender.unwrap_or(plan.owner), CREATE2, &calldata(step))
                    .await?;
            }
        } else {
            plan.check_code(&step.name, step.address, &code)?;
            if step.address == plan.factory {
                verify_implementation(rpc, state, plan.factory, "PaymentFactory").await?;
            }
        }
    }
    let fees = rpc.fees().await?;
    let cost = gas.checked_mul(fees.max).context("Invalid gas quote")?;
    let balance = if let Some(sender) = sender {
        let balance = rpc.balance(sender).await?;
        ensure!(
            balance >= cost,
            "Insufficient deployer balance on {}",
            rpc.id
        );
        Some(balance.to_string())
    } else {
        None
    };
    println!(
        "{}",
        json!({"chain":rpc.id,"missing":missing,"estimated_gas":gas.to_string(),"estimated_max_wei":cost.to_string(),"balance_wei":balance})
    );
    Ok(())
}

pub async fn deploy(
    rpc: &Rpc,
    state: &mut Bundle,
    path: &Path,
    key: &PrivateKeySigner,
) -> Result<()> {
    let id = rpc.id;
    for step in &state.plan.steps {
        let code = rpc.code(step.address).await?;
        if !code.is_empty() {
            state.plan.check_code(&step.name, step.address, &code)?;
            continue;
        }
        if let Some(&hash) = state.chains[&id].transactions.get(&step.name) {
            let transaction = rpc
                .request("eth_getTransactionByHash", json!([hash]))
                .await?;
            if !transaction.is_null() && transaction["blockNumber"].is_null() {
                rpc.wait(hash).await?;
                state
                    .plan
                    .check_code(&step.name, step.address, &rpc.code(step.address).await?)?;
                continue;
            }
            if !transaction.is_null() {
                let receipt = rpc
                    .request("eth_getTransactionReceipt", json!([hash]))
                    .await?;
                ensure!(
                    receipt["status"] == "0x0",
                    "Missing contract after {hash}. Check the RPC before retrying"
                );
            }
        }
        let raw = rpc.signed(key, CREATE2, &calldata(step)).await?;
        state
            .chains
            .get_mut(&id)
            .context("Missing chain")?
            .transactions
            .insert(step.name.clone(), keccak256(&raw));
        save(path, state)?;
        let hash = rpc.broadcast(raw).await?;
        rpc.wait(hash).await?;
        state
            .plan
            .check_code(&step.name, step.address, &rpc.code(step.address).await?)?;
    }
    verify(rpc, state, false).await?;
    Ok(())
}

pub async fn verify(rpc: &Rpc, state: &Bundle, ready: bool) -> Result<Value> {
    let record = state.chains.get(&rpc.id).context("Chain not deployed")?;
    let plan = &state.plan;
    ensure!(
        rpc.height().await? >= record.start_block,
        "Start block is in the future"
    );
    for step in &plan.steps {
        plan.check_code(&step.name, step.address, &rpc.code(step.address).await?)?;
        if let Some(hash) = record.transactions.get(&step.name) {
            let receipt = rpc
                .request("eth_getTransactionReceipt", json!([hash]))
                .await?;
            ensure!(
                receipt["transactionHash"] == json!(hash)
                    && receipt["status"] == "0x1"
                    && crate::blockchain::decoder::number(&receipt["blockNumber"])?
                        >= record.start_block,
                "Invalid deployment receipt for {hash}"
            );
            let tx = rpc
                .request("eth_getTransactionByHash", json!([hash]))
                .await?;
            ensure!(
                tx["blockHash"] == receipt["blockHash"]
                    && tx["to"] == json!(CREATE2)
                    && tx["input"] == json!(calldata(step)),
                "Wrong deployment transaction {hash}"
            );
        }
    }
    plan.check_code(
        "Receiver",
        plan.implementation(),
        &rpc.code(plan.implementation()).await?,
    )?;
    let registry_logic = verify_implementation(rpc, state, plan.registry, "WalletRegistry").await?;
    let factory_logic = verify_implementation(rpc, state, plan.factory, "PaymentFactory").await?;
    let predicted = rpc
        .call(plan.deployer, chain::predictCall { salt: B256::ZERO })
        .await?;
    ensure!(
        rpc.call(plan.deployer, registryCall {}).await? == plan.registry
            && rpc.call(plan.deployer, implementationCall {}).await? == plan.implementation()
            && rpc.call(plan.factory, deployerCall {}).await? == plan.deployer
            && predicted == super::receiver_address(plan.deployer, B256::ZERO),
        "Contract linkage or receiver mismatch on {}",
        rpc.id
    );
    let owner = current_owner(rpc, state).await?;
    let wallets = rpc.call(plan.registry, chain::walletsCall {}).await?;
    let paused = rpc.call(plan.registry, pausedCall {}).await?;
    if ready {
        ensure!(
            !paused && !wallets.is_empty(),
            "Configure wallets and resume chain {} before handoff",
            rpc.id
        );
    }
    Ok(
        json!({"chain":rpc.id,"registry":plan.registry,"deployer":plan.deployer,"factory":plan.factory,
        "registry_implementation":registry_logic,"factory_implementation":factory_logic,"receiver":predicted,"owner":owner,"initial_owner":plan.owner,"executor":state.executor,
        "wallets":wallets,"paused":paused,"start_block":record.start_block}),
    )
}
