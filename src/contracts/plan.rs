use crate::networks;
use alloy::{
    primitives::{Address, B256, Bytes, address, hex, keccak256},
    sol_types::SolValue,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

pub const CREATE2: Address = address!("4e59b44847b379578588920ca78fbf26c0b4956c");
pub const FACTORY_CODE: &[u8] = &hex!(
    "7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe03601600081602082378035828234f58015156039578182fd5b8082525050506014600cf3"
);
pub const IMPLEMENTATION_SLOT: B256 = B256::new(hex!(
    "360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc"
));
pub const STEP_NAMES: [&str; 5] = [
    "WalletRegistry",
    "RegistryProxy",
    "ReceiverDeployer",
    "PaymentFactory",
    "RillProxy",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: String,
    pub address: Address,
    pub data: Bytes,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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

fn check_constructor_args(step: &Step, args: &[u8]) -> Result<()> {
    ensure!(
        step.data.len() > args.len() && step.data.ends_with(args),
        "Invalid constructor arguments for {}",
        step.name
    );
    Ok(())
}

impl Plan {
    pub fn from_steps(owner: Address, steps: [Step; 5]) -> Result<Self> {
        let plan = Self {
            owner,
            registry: steps[1].address,
            deployer: steps[2].address,
            factory: steps[4].address,
            steps,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn implementation(&self) -> Address {
        self.deployer.create(1)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.owner.is_zero(), "Deployment owner is zero");
        for (step, expected_name) in self.steps.iter().zip(STEP_NAMES) {
            ensure!(
                step.name == expected_name,
                "Unexpected deployment step {} (expected {expected_name})",
                step.name
            );
            ensure!(!step.data.is_empty(), "Missing init code for {}", step.name);
            let derived = CREATE2.create2_from_code(B256::ZERO, &step.data);
            ensure!(
                step.address == derived,
                "CREATE2 address mismatch for {}",
                step.name
            );
        }
        ensure!(
            self.registry == self.steps[1].address
                && self.deployer == self.steps[2].address
                && self.factory == self.steps[4].address,
            "Plan addresses do not match deployment steps"
        );
        check_constructor_args(
            &self.steps[1],
            &(self.steps[0].address, self.owner).abi_encode(),
        )?;
        check_constructor_args(&self.steps[2], &self.registry.abi_encode())?;
        check_constructor_args(
            &self.steps[4],
            &(self.steps[3].address, self.deployer).abi_encode(),
        )?;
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
        ensure!(self.version > 0, "Invalid deployment version");
        self.plan.validate()?;
        ensure!(
            !self.executor.is_zero() && self.executor != self.plan.owner,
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
            ensure!(
                !data.chains.is_empty(),
                "No supported deployments in this file"
            );
        }
        data.validate()?;
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::OpenOptionsExt};

    fn save(path: &Path, data: &impl Serialize) -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(&serde_json::to_vec_pretty(data)?)?;
        Ok(())
    }

    fn make_step(name: &str, init: &[u8], args: Vec<u8>) -> Step {
        let data: Bytes = [init, &args].concat().into();
        let address = CREATE2.create2_from_code(B256::ZERO, &data);
        Step {
            name: name.into(),
            address,
            data,
        }
    }

    fn sample_plan(owner: Address) -> Result<Plan> {
        let registry_logic = make_step("WalletRegistry", &[0x60, 0x01], vec![]);
        let registry = make_step(
            "RegistryProxy",
            &[0x60, 0x02],
            (registry_logic.address, owner).abi_encode(),
        );
        let deployer = make_step(
            "ReceiverDeployer",
            &[0x60, 0x03],
            registry.address.abi_encode(),
        );
        let factory_logic = make_step("PaymentFactory", &[0x60, 0x04], vec![]);
        let factory = make_step(
            "RillProxy",
            &[0x60, 0x05],
            (factory_logic.address, deployer.address).abi_encode(),
        );
        Plan::from_steps(
            owner,
            [registry_logic, registry, deployer, factory_logic, factory],
        )
    }

    #[test]
    fn legacy_handoff_keeps_supported_chains_and_rejects_an_empty_selection() -> Result<()> {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut bundle = Bundle {
            version: 1,
            plan: sample_plan(Address::repeat_byte(1))?,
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
    fn handoff_validates_create2_steps_constructor_links_and_cross_chain_executor() -> Result<()> {
        let owner = Address::repeat_byte(1);
        let mut bundle = Bundle {
            version: 1,
            plan: sample_plan(owner)?,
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

        // Tampering with constructor arguments (even with a recomputed CREATE2 address) is rejected.
        bundle.plan = sample_plan(owner)?;
        let bad_args = (bundle.plan.steps[0].address, Address::repeat_byte(9)).abi_encode();
        bundle.plan.steps[1] = make_step("RegistryProxy", &[0x60, 0x02], bad_args);
        bundle.plan.registry = bundle.plan.steps[1].address;
        assert!(bundle.plan.validate().is_err());

        bundle.plan = sample_plan(owner)?;
        bundle.version = 0;
        assert!(bundle.validate().is_err());

        // Any version >= 1 is accepted without static release registration.
        bundle.version = 2;
        bundle.validate()?;
        Ok(())
    }
}
