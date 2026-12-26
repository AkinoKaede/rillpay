use super::{
    plan::{Bundle, CREATE2, IMPLEMENTATION_SLOT, Step},
    rpc::Rpc,
};
use crate::chain;
use alloy::{
    primitives::{Address, B256, Bytes, FixedBytes, keccak256},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const REGISTRY_KIND: &str = "rillpay.WalletRegistry";
const FACTORY_KIND: &str = "rillpay.PaymentFactory";

sol! {
    function owner() external view returns (address);
    function pendingOwner() external view returns (address);
    function paused() external view returns (bool);
    function registry() external view returns (address);
    function deployer() external view returns (address);
    function implementation() external view returns (address);
    function proxiableUUID() external view returns (bytes32);
    function upgradeKind() external pure returns (bytes32);
    function rillPayComponent() external pure returns (bytes4);
}

fn delegated(code: &[u8]) -> bool {
    code.starts_with(&[0xef, 0x01, 0x00])
}

fn calldata(step: &Step) -> Bytes {
    [B256::ZERO.as_slice(), step.data.as_ref()].concat().into()
}

fn component_selector() -> FixedBytes<4> {
    FixedBytes::from(rillPayComponentCall::SELECTOR)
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

async fn proxy_implementation(rpc: &Rpc, proxy: Address) -> Result<Address> {
    let slot: B256 = serde_json::from_value(
        rpc.request(
            "eth_getStorageAt",
            json!([proxy, IMPLEMENTATION_SLOT, "latest"]),
        )
        .await?,
    )?;
    let logic = Address::from_word(slot);
    ensure!(!logic.is_zero(), "Missing proxy implementation at {proxy}");
    Ok(logic)
}

async fn verify_implementation(
    rpc: &Rpc,
    proxy: Address,
    name: &str,
    expected_kind: B256,
) -> Result<Address> {
    let logic = proxy_implementation(rpc, proxy).await?;
    let code = rpc.code(logic).await?;
    ensure!(
        !code.is_empty() && !delegated(&code),
        "Missing or delegated {name} implementation at {logic}"
    );
    let uuid = rpc
        .call(logic, proxiableUUIDCall {})
        .await
        .with_context(|| format!("Incompatible {name} implementation at {logic}"))?;
    let logic_kind = rpc
        .call(logic, upgradeKindCall {})
        .await
        .with_context(|| format!("Incompatible {name} implementation at {logic}"))?;
    let proxy_kind = rpc
        .call(proxy, upgradeKindCall {})
        .await
        .with_context(|| format!("Incompatible {name} proxy at {proxy}"))?;
    let component = rpc
        .call(proxy, rillPayComponentCall {})
        .await
        .with_context(|| format!("Incompatible {name} proxy at {proxy}"))?;
    ensure!(
        uuid == IMPLEMENTATION_SLOT
            && logic_kind == expected_kind
            && proxy_kind == expected_kind
            && component == component_selector(),
        "Incompatible {name} implementation at {logic}"
    );
    Ok(logic)
}

pub async fn verify(rpc: &Rpc, state: &Bundle, ready: bool) -> Result<Value> {
    let record = state.chains.get(&rpc.id).context("Chain not deployed")?;
    let plan = &state.plan;
    ensure!(
        rpc.height().await? >= record.start_block,
        "Start block is in the future"
    );
    for step in &plan.steps {
        let code = rpc.code(step.address).await?;
        ensure!(
            !code.is_empty() && !delegated(&code),
            "Missing or delegated {} at {}",
            step.name,
            step.address
        );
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
    let receiver_impl = plan.implementation();
    let receiver_code = rpc.code(receiver_impl).await?;
    ensure!(
        !receiver_code.is_empty() && !delegated(&receiver_code),
        "Missing or delegated Receiver at {receiver_impl}"
    );
    let registry_logic = verify_implementation(
        rpc,
        plan.registry,
        "WalletRegistry",
        keccak256(REGISTRY_KIND),
    )
    .await?;
    let factory_logic =
        verify_implementation(rpc, plan.factory, "PaymentFactory", keccak256(FACTORY_KIND)).await?;
    let predicted = rpc
        .call(plan.deployer, chain::predictCall { salt: B256::ZERO })
        .await?;
    ensure!(
        rpc.call(plan.deployer, rillPayComponentCall {}).await? == component_selector()
            && rpc.call(receiver_impl, rillPayComponentCall {}).await? == component_selector()
            && rpc.call(receiver_impl, registryCall {}).await? == plan.registry
            && rpc.call(plan.deployer, registryCall {}).await? == plan.registry
            && rpc.call(plan.deployer, implementationCall {}).await? == receiver_impl
            && rpc.call(plan.factory, deployerCall {}).await? == plan.deployer
            && predicted == super::receiver_address(plan.deployer, B256::ZERO),
        "Contract linkage or receiver mismatch on {}",
        rpc.id
    );
    let owner = current_owner(rpc, state).await?;
    let pending_owner = rpc.call(plan.registry, pendingOwnerCall {}).await?;
    let wallets = rpc.call(plan.registry, chain::walletsCall {}).await?;
    let paused = rpc.call(plan.registry, pausedCall {}).await?;
    if ready {
        ensure!(
            !paused && !wallets.is_empty(),
            "Configure wallets and resume chain {} before handoff",
            rpc.id
        );
    }
    Ok(json!({
        "chain": rpc.id,
        "version": state.version,
        "registry": plan.registry,
        "deployer": plan.deployer,
        "factory": plan.factory,
        "registry_implementation": registry_logic,
        "factory_implementation": factory_logic,
        "receiver": predicted,
        "owner": owner,
        "pending_owner": pending_owner,
        "initial_owner": plan.owner,
        "executor": state.executor,
        "wallets": wallets,
        "paused": paused,
        "start_block": record.start_block,
    }))
}
