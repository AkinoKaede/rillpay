// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Test} from "forge-std/Test.sol";
import {DeployScript} from "../script/Deploy.s.sol";
import {DevnetScript} from "../script/Devnet.s.sol";
import {WalletRegistry, ReceiverDeployer, PaymentFactory} from "../src/RillPay.sol";
import {TestToken} from "./mocks/TestToken.sol";

contract DeployScriptTest is Test {
    bytes internal constant CREATE2_FACTORY_CODE =
        hex"7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe03601600081602082378035828234f58015156039578182fd5b8082525050506014600cf3";

    DeployScript internal deployScript;
    DevnetScript internal devnetScript;

    function setUp() public {
        deployScript = new DeployScript();
        devnetScript = new DevnetScript();
        vm.etch(CREATE2_FACTORY, CREATE2_FACTORY_CODE);
    }

    function testDeploySourceDeterministicIdempotentAndHandoffReplayable() public {
        address safe = makeAddr("safe");
        address executor = makeAddr("executor");
        vm.etch(safe, hex"6001"); // contract code simulating Safe

        DeployScript.DeployPlan memory plan = deployScript.buildSourcePlan(1, safe);
        DeployScript.DeployPlan memory first = deployScript.deployPlan(plan, executor, false);
        assertEq(WalletRegistry(first.registry).owner(), safe);
        assertEq(address(ReceiverDeployer(first.deployer).registry()), first.registry);
        assertEq(address(PaymentFactory(first.factory).deployer()), first.deployer);
        assertTrue(first.registry.code.length > 0);
        assertTrue(first.factory.code.length > 0);

        // Re-running on the same chain skips already-deployed steps cleanly.
        DeployScript.DeployPlan memory second = deployScript.deployPlan(plan, executor, false);
        assertEq(second.registry, first.registry);
        assertEq(second.deployer, first.deployer);
        assertEq(second.factory, first.factory);

        // Exporting to Bundle JSON and parsing it back reproduces the exact same CREATE2 plan.
        string memory bundleJson = deployScript.formatBundle(first, executor, "{}");
        DeployScript.DeployPlan memory replayed = deployScript.parseHandoffPlan(bundleJson);
        assertEq(replayed.version, first.version);
        assertEq(replayed.owner, first.owner);
        assertEq(replayed.registry, first.registry);
        assertEq(replayed.deployer, first.deployer);
        assertEq(replayed.factory, first.factory);
        for (uint256 i = 0; i < 5; i++) {
            assertEq(replayed.addresses[i], first.addresses[i]);
            assertEq(keccak256(replayed.initCodes[i]), keccak256(first.initCodes[i]));
        }
    }

    function testDeployRejectsEoaOwnerUnlessAllowed() public {
        address eoa = makeAddr("eoa");
        address executor = makeAddr("executor");
        DeployScript.DeployPlan memory plan = deployScript.buildSourcePlan(1, eoa);

        vm.expectRevert("Owner has no code; pass RILLPAY_EOA_OWNER=true for EOA");
        deployScript.deployPlan(plan, executor, false);

        DeployScript.DeployPlan memory deployed = deployScript.deployPlan(plan, executor, true);
        assertEq(WalletRegistry(deployed.registry).owner(), eoa);
    }

    function testDeployRejectsDelegatedOwner() public {
        address delegated = makeAddr("delegated");
        address executor = makeAddr("executor");
        vm.etch(delegated, hex"ef01001122334455667788990011223344556677889900");
        DeployScript.DeployPlan memory plan = deployScript.buildSourcePlan(1, delegated);

        vm.expectRevert("Owner has EIP-7702 delegation");
        deployScript.deployPlan(plan, executor, true);
    }

    function testDevnetFreshAndResume() public {
        vm.chainId(31337);

        (string memory manifest, address predicted) = devnetScript.run(1, "");

        address registry = vm.parseJsonAddress(manifest, ".registry");
        address deployer = vm.parseJsonAddress(manifest, ".deployer");
        address factory = vm.parseJsonAddress(manifest, ".factory");
        address payer = vm.parseJsonAddress(manifest, ".payer");
        address usdc = vm.parseJsonAddress(manifest, ".tokens.USDC");
        address usds = vm.parseJsonAddress(manifest, ".tokens.USDS");

        assertEq(vm.parseJsonUint(manifest, ".chain_id"), 31337);
        assertEq(ReceiverDeployer(deployer).predict(bytes32(0)), predicted);
        assertTrue(WalletRegistry(registry).allowedAssets(usdc));
        assertTrue(WalletRegistry(registry).allowedAssets(usds));
        assertEq(TestToken(usdc).decimals(), 6);
        assertEq(TestToken(usdc).balanceOf(payer), 500_000 * 1e6);

        // Resuming with existing manifest reuses all deployed contracts and tokens.
        (string memory resumed, address resumedPredicted) = devnetScript.run(1, manifest);
        assertEq(resumedPredicted, predicted);
        assertEq(vm.parseJsonAddress(resumed, ".registry"), registry);
        assertEq(vm.parseJsonAddress(resumed, ".deployer"), deployer);
        assertEq(vm.parseJsonAddress(resumed, ".factory"), factory);
        assertEq(vm.parseJsonAddress(resumed, ".tokens.USDC"), usdc);
    }

    function testDevnetResumesDottedTokenSymbolUsdcE() public {
        vm.chainId(31337);
        (string memory manifest,) = devnetScript.run(10, "");
        address usdcE = vm.parseJsonAddress(manifest, ".tokens['USDC.e']");
        assertEq(TestToken(usdcE).symbol(), "USDC.e");

        (string memory resumed,) = devnetScript.run(10, manifest);
        assertEq(vm.parseJsonAddress(resumed, ".tokens['USDC.e']"), usdcE);
    }

    function testParseBroadcastChainExtractsHexStartBlockAndStepHashes() public {
        address safe = makeAddr("safe");
        address executor = makeAddr("executor");
        DeployScript.DeployPlan memory p = deployScript.buildSourcePlan(1, safe);
        bytes32 h0 = keccak256("tx0");
        bytes32 h1 = keccak256("tx1");
        string memory mockBroadcast = string.concat(
            '{"transactions":[{"hash":"',
            vm.toString(h0),
            '","transaction":{"to":"',
            vm.toString(CREATE2_FACTORY),
            '","input":"',
            vm.toString(bytes.concat(bytes32(0), p.initCodes[0])),
            '"}},{"hash":"',
            vm.toString(h1),
            '","transaction":{"to":"',
            vm.toString(CREATE2_FACTORY),
            '","input":"',
            vm.toString(bytes.concat(bytes32(0), p.initCodes[1])),
            '"}}],"receipts":[{"blockNumber":"0x18"},{"blockNumber":"0x16"}]}'
        );
        string memory parsed = deployScript.parseBroadcastChain(p, executor, 10, mockBroadcast);
        assertEq(vm.parseJsonUint(parsed, ".chain_id"), 10);
        assertEq(vm.parseJsonUint(parsed, ".start_block"), 22);
        assertEq(vm.parseJsonAddress(parsed, ".registry"), p.registry);
        assertEq(vm.parseJsonAddress(parsed, ".deployer"), p.deployer);
        assertEq(vm.parseJsonAddress(parsed, ".factory"), p.factory);
        assertEq(vm.parseJsonAddress(parsed, ".executor"), executor);
        assertEq(vm.parseJsonBytes32(parsed, ".transactions.WalletRegistry"), h0);
        assertEq(vm.parseJsonBytes32(parsed, ".transactions.RegistryProxy"), h1);
    }
}
