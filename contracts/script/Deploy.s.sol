// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Script, console2} from "forge-std/Script.sol";
import {WalletRegistry, RegistryProxy, ReceiverDeployer, PaymentFactory, RillProxy} from "../src/RillPay.sol";

/// @notice Deterministic CREATE2 deployment and handoff builder for RillPay.
/// @dev    - `plan()` / `run()` compile directly from `src/RillPay.sol` and deploy through
///           Nick's CREATE2 factory so every chain shares identical addresses.
///         - Set `RILLPAY_HANDOFF` to an existing `handoff.rillpay` file to expand an
///           existing cluster onto a new chain with byte-for-byte identical CREATE2 addresses.
///         - `handoff(...)` and `handoffFrom(...)` read Foundry broadcast receipts under
///           `broadcast/Deploy.s.sol/` and emit the Bundle JSON consumed by
///           `rillpay contracts import`.
contract DeployScript is Script {
    bytes internal constant CREATE2_FACTORY_CODE =
        hex"7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe03601600081602082378035828234f58015156039578182fd5b8082525050506014600cf3";
    bytes32 internal constant DEPLOY_SALT = bytes32(0);
    bytes32 internal constant IMPLEMENTATION_SLOT = 0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc;

    struct DeployPlan {
        uint256 version;
        address owner;
        address registryLogic;
        address registry;
        address deployer;
        address factoryLogic;
        address factory;
        string[5] names;
        address[5] addresses;
        bytes[5] initCodes;
    }

    function buildSourcePlan(uint256 version, address owner) public pure returns (DeployPlan memory p) {
        require(version > 0, "Invalid version");
        require(owner != address(0), "RILLPAY_OWNER is zero");

        p.version = version;
        p.owner = owner;
        p.names = ["WalletRegistry", "RegistryProxy", "ReceiverDeployer", "PaymentFactory", "RillProxy"];

        p.initCodes[0] = type(WalletRegistry).creationCode;
        p.addresses[0] = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[0]), CREATE2_FACTORY);
        p.registryLogic = p.addresses[0];

        p.initCodes[1] = bytes.concat(type(RegistryProxy).creationCode, abi.encode(p.registryLogic, owner));
        p.addresses[1] = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[1]), CREATE2_FACTORY);
        p.registry = p.addresses[1];

        p.initCodes[2] = bytes.concat(type(ReceiverDeployer).creationCode, abi.encode(p.registry));
        p.addresses[2] = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[2]), CREATE2_FACTORY);
        p.deployer = p.addresses[2];

        p.initCodes[3] = type(PaymentFactory).creationCode;
        p.addresses[3] = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[3]), CREATE2_FACTORY);
        p.factoryLogic = p.addresses[3];

        p.initCodes[4] = bytes.concat(type(RillProxy).creationCode, abi.encode(p.factoryLogic, p.deployer));
        p.addresses[4] = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[4]), CREATE2_FACTORY);
        p.factory = p.addresses[4];
    }

    function buildHandoffPlan(string memory handoffPath) public view returns (DeployPlan memory p) {
        return parseHandoffPlan(vm.readFile(handoffPath));
    }

    function parseHandoffPlan(string memory raw) public pure returns (DeployPlan memory p) {
        p.version = vm.parseJsonUint(raw, ".version");
        require(p.version > 0, "Invalid version");
        p.owner = vm.parseJsonAddress(raw, ".plan.owner");
        require(p.owner != address(0), "Handoff owner is zero");
        p.names = ["WalletRegistry", "RegistryProxy", "ReceiverDeployer", "PaymentFactory", "RillProxy"];

        for (uint256 i = 0; i < 5; i++) {
            string memory prefix = string.concat(".plan.steps[", vm.toString(i), "]");
            string memory stepName = vm.parseJsonString(raw, string.concat(prefix, ".name"));
            require(keccak256(bytes(stepName)) == keccak256(bytes(p.names[i])), "Unexpected handoff step");
            p.initCodes[i] = vm.parseJsonBytes(raw, string.concat(prefix, ".data"));
            require(p.initCodes[i].length > 0, "Empty handoff init code");
            p.addresses[i] = vm.parseJsonAddress(raw, string.concat(prefix, ".address"));
            address derived = vm.computeCreate2Address(DEPLOY_SALT, keccak256(p.initCodes[i]), CREATE2_FACTORY);
            require(p.addresses[i] == derived, string.concat("CREATE2 mismatch for ", p.names[i]));
        }

        p.registryLogic = p.addresses[0];
        p.registry = p.addresses[1];
        p.deployer = p.addresses[2];
        p.factoryLogic = p.addresses[3];
        p.factory = p.addresses[4];
        require(vm.parseJsonAddress(raw, ".plan.registry") == p.registry, "Registry mismatch in handoff");
        require(vm.parseJsonAddress(raw, ".plan.deployer") == p.deployer, "Deployer mismatch in handoff");
        require(vm.parseJsonAddress(raw, ".plan.factory") == p.factory, "Factory mismatch in handoff");
    }

    /// @notice Dry-run prediction and preflight check (does not broadcast).
    function plan() external returns (DeployPlan memory p) {
        address executor;
        (p, executor) = _resolveEnvPlan();
        bool allowEoaOwner = vm.envOr("RILLPAY_EOA_OWNER", false);

        _preflight(p, executor, allowEoaOwner);
        _logPlan(p, executor);
    }

    /// @notice Deploy deterministically via Nick's CREATE2 factory on the target chain.
    function run() external returns (DeployPlan memory p) {
        address executor;
        (p, executor) = _resolveEnvPlan();
        bool allowEoaOwner = vm.envOr("RILLPAY_EOA_OWNER", false);

        p = deployPlan(p, executor, allowEoaOwner);
    }

    /// @notice Parameterized deployment entry point for scripts and tests.
    function deployPlan(DeployPlan memory p, address executor, bool allowEoaOwner) public returns (DeployPlan memory) {
        _preflight(p, executor, allowEoaOwner);

        uint256 startBlock = block.number;
        vm.startBroadcast();
        for (uint256 i = 0; i < 5; i++) {
            if (p.addresses[i].code.length != 0) {
                continue;
            }
            bytes memory payload = bytes.concat(DEPLOY_SALT, p.initCodes[i]);
            (bool ok, bytes memory ret) = CREATE2_FACTORY.call(payload);
            require(ok, string.concat("CREATE2 failed for ", p.names[i]));
            require(ret.length == 20, string.concat("Invalid CREATE2 return for ", p.names[i]));
            address deployed = address(bytes20(ret));
            require(deployed == p.addresses[i], string.concat("CREATE2 address mismatch for ", p.names[i]));
        }
        vm.stopBroadcast();

        _verifyPostDeploy(p);
        _logPlan(p, executor);
        console2.log("start_block:", startBlock);
        return p;
    }

    /// @notice Build a self-contained Bundle handoff JSON from source compilation + broadcast receipts.
    function handoff(uint256 version, address owner, address executor, uint256[] calldata chainIds)
        public
        view
        returns (string memory json)
    {
        DeployPlan memory p = buildSourcePlan(version, owner);
        json = _buildHandoff(p, executor, chainIds);
    }

    /// @notice Build a self-contained Bundle handoff JSON when expanding an existing handoff to new chains.
    function handoffFrom(string calldata existingHandoffPath, uint256[] calldata chainIds)
        public
        view
        returns (string memory json)
    {
        string memory raw = vm.readFile(existingHandoffPath);
        DeployPlan memory p = parseHandoffPlan(raw);
        address executor = vm.parseJsonAddress(raw, ".executor");
        json = _buildHandoff(p, executor, chainIds);
    }

    function formatBundle(DeployPlan memory p, address executor, string memory chainsJson)
        public
        pure
        returns (string memory)
    {
        string memory stepsJson = "[";
        for (uint256 i = 0; i < 5; i++) {
            if (i > 0) stepsJson = string.concat(stepsJson, ",");
            stepsJson = string.concat(
                stepsJson,
                '{"name":"',
                p.names[i],
                '","address":"',
                vm.toString(p.addresses[i]),
                '","data":"',
                vm.toString(p.initCodes[i]),
                '"}'
            );
        }
        stepsJson = string.concat(stepsJson, "]");

        string memory planJson = string.concat(
            '{"owner":"',
            vm.toString(p.owner),
            '","registry":"',
            vm.toString(p.registry),
            '","deployer":"',
            vm.toString(p.deployer),
            '","factory":"',
            vm.toString(p.factory),
            '","steps":',
            stepsJson,
            "}"
        );

        return string.concat(
            '{"version":',
            vm.toString(p.version),
            ',"plan":',
            planJson,
            ',"executor":"',
            vm.toString(executor),
            '","chains":',
            chainsJson,
            "}"
        );
    }

    function parseBroadcastChain(DeployPlan memory p, address executor, uint256 cid, string memory raw)
        public
        view
        returns (string memory chainJson)
    {
        bytes32[5] memory expectedInputHashes;
        for (uint256 i = 0; i < 5; i++) {
            expectedInputHashes[i] = keccak256(bytes.concat(DEPLOY_SALT, p.initCodes[i]));
        }

        uint256 startBlock = type(uint256).max;
        uint256 receiptCount = 0;
        for (uint256 r = 0; vm.keyExistsJson(raw, string.concat(".receipts[", vm.toString(r), "]")); r++) {
            uint256 blk = vm.parseJsonUint(raw, string.concat(".receipts[", vm.toString(r), "].blockNumber"));
            if (blk < startBlock) {
                startBlock = blk;
            }
            receiptCount++;
        }
        require(receiptCount > 0, string.concat("No receipts for chain ", vm.toString(cid)));

        string memory txsJson = "{";
        bool firstTx = true;
        for (uint256 t = 0; vm.keyExistsJson(raw, string.concat(".transactions[", vm.toString(t), "]")); t++) {
            string memory prefix = string.concat(".transactions[", vm.toString(t), "]");
            address to = vm.parseJsonAddress(raw, string.concat(prefix, ".transaction.to"));
            if (to != CREATE2_FACTORY) continue;
            bytes memory input = vm.parseJsonBytes(raw, string.concat(prefix, ".transaction.input"));
            bytes32 txHash = vm.parseJsonBytes32(raw, string.concat(prefix, ".hash"));
            bytes32 inputHash = keccak256(input);
            for (uint256 s = 0; s < 5; s++) {
                if (inputHash == expectedInputHashes[s]) {
                    if (!firstTx) txsJson = string.concat(txsJson, ",");
                    txsJson = string.concat(txsJson, '"', p.names[s], '":"', vm.toString(txHash), '"');
                    firstTx = false;
                    break;
                }
            }
        }
        txsJson = string.concat(txsJson, "}");

        chainJson = string.concat(
            '{"chain_id":',
            vm.toString(cid),
            ',"start_block":',
            vm.toString(startBlock),
            ',"registry":"',
            vm.toString(p.registry),
            '","deployer":"',
            vm.toString(p.deployer),
            '","factory":"',
            vm.toString(p.factory),
            '","executor":"',
            vm.toString(executor),
            '","transactions":',
            txsJson,
            "}"
        );
    }

    function _buildHandoff(DeployPlan memory p, address executor, uint256[] calldata chainIds)
        internal
        view
        returns (string memory json)
    {
        require(chainIds.length > 0, "Provide at least one chain ID");
        require(executor != address(0) && p.owner != executor, "Invalid owner or executor");

        string memory chainsJson = "{";
        for (uint256 c = 0; c < chainIds.length; c++) {
            uint256 cid = chainIds[c];
            string memory file = string.concat("broadcast/Deploy.s.sol/", vm.toString(cid), "/run-latest.json");
            string memory raw = vm.readFile(file);
            if (c > 0) chainsJson = string.concat(chainsJson, ",");
            chainsJson =
                string.concat(chainsJson, '"', vm.toString(cid), '":', parseBroadcastChain(p, executor, cid, raw));
        }
        chainsJson = string.concat(chainsJson, "}");

        json = formatBundle(p, executor, chainsJson);
        console2.log(json);
    }

    function _resolveEnvPlan() internal view returns (DeployPlan memory p, address executor) {
        string memory handoffPath = vm.envOr("RILLPAY_HANDOFF", string(""));
        if (bytes(handoffPath).length > 0) {
            string memory raw = vm.readFile(handoffPath);
            p = parseHandoffPlan(raw);
            executor = vm.envOr("RILLPAY_EXECUTOR", vm.parseJsonAddress(raw, ".executor"));
        } else {
            uint256 version = vm.envOr("RILLPAY_RELEASE", uint256(1));
            address owner = vm.envAddress("RILLPAY_OWNER");
            p = buildSourcePlan(version, owner);
            executor = vm.envAddress("RILLPAY_EXECUTOR");
        }
    }

    function _preflight(DeployPlan memory p, address executor, bool allowEoaOwner) internal {
        require(executor != address(0), "RILLPAY_EXECUTOR is zero");
        require(p.owner != executor, "Owner and executor must differ");
        require(
            keccak256(CREATE2_FACTORY.code) == keccak256(CREATE2_FACTORY_CODE),
            "Missing or incompatible CREATE2 factory"
        );

        address authority = p.registry.code.length == 0 ? p.owner : WalletRegistry(p.registry).owner();
        require(authority != address(0) && authority != executor, "Invalid registry owner");
        require(!_isDelegated(authority), "Owner has EIP-7702 delegation");
        require(allowEoaOwner || authority.code.length > 0, "Owner has no code; pass RILLPAY_EOA_OWNER=true for EOA");

        bool transientOk;
        assembly ("memory-safe") {
            tstore(0x72696c6c, 1)
            transientOk := eq(tload(0x72696c6c), 1)
            tstore(0x72696c6c, 0)
        }
        require(transientOk, "Chain lacks transient storage");
    }

    function _verifyPostDeploy(DeployPlan memory p) internal view {
        require(address(ReceiverDeployer(p.deployer).registry()) == p.registry, "Deployer registry mismatch");
        require(address(PaymentFactory(p.factory).deployer()) == p.deployer, "Factory deployer mismatch");
        address regImpl = address(uint160(uint256(vm.load(p.registry, IMPLEMENTATION_SLOT))));
        address facImpl = address(uint160(uint256(vm.load(p.factory, IMPLEMENTATION_SLOT))));
        require(regImpl != address(0) && facImpl != address(0), "Missing proxy implementation");
        require(ReceiverDeployer(p.deployer).predict(bytes32(0)) != address(0), "Invalid receiver prediction");
    }

    function _isDelegated(address account) internal view returns (bool) {
        bytes memory code = account.code;
        return code.length >= 3 && code[0] == 0xef && code[1] == 0x01 && code[2] == 0x00;
    }

    function _logPlan(DeployPlan memory p, address executor) internal view {
        console2.log("Release version:      ", p.version);
        console2.log("Chain ID:             ", block.chainid);
        console2.log("Owner:                ", p.owner);
        console2.log("Executor:             ", executor);
        console2.log("WalletRegistry (impl):", p.registryLogic);
        console2.log("RegistryProxy:        ", p.registry);
        console2.log("ReceiverDeployer:     ", p.deployer);
        console2.log("PaymentFactory (impl):", p.factoryLogic);
        console2.log("RillProxy (factory):  ", p.factory);
    }
}
