use crate::networks;
use alloy::{
    primitives::{Address, B256, Bytes, address, hex, keccak256},
    sol_types::SolValue,
};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, sync::LazyLock,
};

pub const CREATE2: Address = address!("4e59b44847b379578588920ca78fbf26c0b4956c");
pub const FACTORY_CODE: &[u8] = &hex!(
    "7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe03601600081602082378035828234f58015156039578182fd5b8082525050506014600cf3"
);
pub const IMPLEMENTATION_SLOT: B256 = B256::new(hex!(
    "360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc"
));

#[derive(Deserialize)]
struct Slot {
    name: String,
    offsets: Vec<usize>,
}
#[derive(Deserialize)]
struct Artifact {
    init: Bytes,
    runtime: Bytes,
    slots: Vec<Slot>,
}
static V1: LazyLock<BTreeMap<String, Artifact>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../contracts/releases/v1.json"))
        .expect("embedded contract release")
});

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: String,
    pub address: Address,
    pub data: Bytes,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub owner: Address,
    pub registry: Address,
    pub deployer: Address,
    pub factory: Address,
    pub steps: [Step; 5],
}

/// The first CREATE in ReceiverDeployer constructs the immutable EIP-1167 implementation.
pub(crate) fn receiver_address(deployer: Address, salt: B256) -> Address {
    let code = [
        &hex!("3d602d80600a3d3981f3363d3d373d3d3d363d73")[..],
        deployer.create(1).as_slice(),
        &hex!("5af43d82803e903d91602b57fd5bf3"),
    ]
    .concat();
    deployer.create2_from_code(salt, code)
}

impl Plan {
    pub fn new(owner: Address) -> Self {
        let step = |name: &str, args: Vec<u8>| {
            let data = [V1[name].init.as_ref(), &args].concat();
            let address = CREATE2.create2_from_code(B256::ZERO, &data);
            Step {
                name: name.into(),
                address,
                data: data.into(),
            }
        };
        let registry_logic = step("WalletRegistry", vec![]);
        let registry = step(
            "RegistryProxy",
            (registry_logic.address, owner).abi_encode(),
        );
        let deployer = step("ReceiverDeployer", registry.address.abi_encode());
        let logic = step("PaymentFactory", vec![]);
        let proxy = step("RillProxy", (logic.address, deployer.address).abi_encode());
        Self {
            owner,
            registry: registry.address,
            deployer: deployer.address,
            factory: proxy.address,
            steps: [registry_logic, registry, deployer, logic, proxy],
        }
    }

    pub fn implementation(&self) -> Address {
        self.deployer.create(1)
    }

    // Patch solc's immutable references exactly as the constructor does.
    pub fn check_code(&self, name: &str, address: Address, actual: &[u8]) -> Result<()> {
        let artifact = &V1[name];
        let mut expected = artifact.runtime.to_vec();
        for slot in &artifact.slots {
            let value = match slot.name.as_str() {
                "__self" => address,
                "registry" => self.registry,
                "implementation" => self.implementation(),
                "deployer" => self.deployer,
                _ => bail!("Unknown immutable {}", slot.name),
            };
            for &offset in &slot.offsets {
                expected[offset..offset + 32].copy_from_slice(&value.into_word()[..]);
            }
        }
        ensure!(expected == actual, "{name} runtime mismatch at {address}");
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub chain_id: i32,
    pub start_block: i64,
    pub registry: Address,
    pub deployer: Address,
    pub factory: Address,
    pub executor: Address,
    pub transactions: BTreeMap<String, B256>,
}

// Only these typed public fields cross the workstation/server boundary.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub version: u32,
    pub plan: Plan,
    pub executor: Address,
    pub chains: BTreeMap<i32, Deployment>,
}

impl Bundle {
    pub fn manifest(&self, chain_id: i32, start_block: i64) -> Deployment {
        Deployment {
            chain_id,
            start_block,
            registry: self.plan.registry,
            deployer: self.plan.deployer,
            factory: self.plan.factory,
            executor: self.executor,
            transactions: BTreeMap::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1 && self.plan == Plan::new(self.plan.owner),
            "Unknown or modified CREATE2 release"
        );
        ensure!(
            !self.executor.is_zero()
                && !self.plan.owner.is_zero()
                && self.executor != self.plan.owner,
            "Owner and executor must be distinct nonzero addresses"
        );
        for (&id, record) in &self.chains {
            ensure!(
                networks::catalog_entry(id).is_some() && record.start_block > 0,
                "Invalid chain or start block on {id}"
            );
            let mut expected = self.manifest(id, record.start_block);
            for (name, hash) in &record.transactions {
                ensure!(
                    self.plan.steps.iter().any(|step| step.name == *name),
                    "Unknown deployment step"
                );
                expected.transactions.insert(name.clone(), *hash);
            }
            ensure!(
                record == &expected,
                "Conflicting deployment or executor on {id}"
            );
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> B256 {
        keccak256(
            (
                self.plan.owner,
                self.executor,
                self.plan.registry,
                self.plan.deployer,
                self.plan.factory,
            )
                .abi_encode(),
        )
    }

    pub fn read(path: &Path) -> Result<Self> {
        let mut data: Self = serde_json::from_slice(&fs::read(path)?)?;
        if data.chains.remove(&networks::RETIRED_BLAST).is_some() {
            // An empty selection could turn a resumed --all deployment into every network.
            ensure!(
                !data.chains.is_empty(),
                "No supported deployments in this file"
            );
        }
        data.validate()?;
        Ok(data)
    }
}

pub fn save(path: &Path, data: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(uuid::Uuid::new_v4().to_string());
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(data)?)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_handoff_keeps_supported_chains_and_rejects_an_empty_selection() -> Result<()> {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut bundle = Bundle {
            version: 1,
            plan: Plan::new(Address::repeat_byte(1)),
            executor: Address::repeat_byte(2),
            chains: BTreeMap::new(),
        };
        let retired = networks::RETIRED_BLAST;
        bundle.chains.insert(retired, bundle.manifest(retired, 17));
        save(&path, &bundle)?;
        let retired_only = Bundle::read(&path);
        bundle.chains.insert(1, bundle.manifest(1, 17));
        save(&path, &bundle)?;
        let mixed = Bundle::read(&path);
        fs::remove_file(&path)?;
        assert!(retired_only.is_err());
        assert_eq!(mixed?.chains.keys().copied().collect::<Vec<_>>(), [1]);
        Ok(())
    }

    #[test]
    fn handoff_pins_creation_code_and_cross_chain_executor() -> Result<()> {
        let mut bundle = Bundle {
            version: 1,
            plan: Plan::new(Address::repeat_byte(1)),
            executor: Address::repeat_byte(2),
            chains: BTreeMap::new(),
        };
        for id in [1, 8453] {
            bundle.chains.insert(id, bundle.manifest(id, 17));
        }
        bundle.validate()?;
        let mut data = serde_json::to_value(&bundle)?;
        data["rpc"] = serde_json::json!("credential");
        assert!(serde_json::from_value::<Bundle>(data).is_err());
        bundle.chains.get_mut(&8453).unwrap().executor = Address::repeat_byte(3);
        assert!(bundle.validate().is_err());
        bundle.chains.remove(&8453);
        bundle.plan.steps[0].data = Bytes::new();
        assert!(bundle.validate().is_err());
        Ok(())
    }
}
