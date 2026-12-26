// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Test} from "forge-std/Test.sol";
import {DevnetScript} from "../script/Devnet.s.sol";
import {GovernScript} from "../script/Govern.s.sol";
import {WalletRegistry, PaymentFactory} from "../src/RillPay.sol";

contract GovernScriptTest is Test {
    bytes32 internal constant IMPLEMENTATION_SLOT = 0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc;

    DevnetScript internal devnet;
    GovernScript internal govern;

    string internal manifest;
    address internal registry;
    address internal factory;
    address internal executor;
    address internal usds;
    address internal wbtc;

    function setUp() public {
        vm.chainId(31337);
        devnet = new DevnetScript();
        govern = new GovernScript();

        (manifest,) = devnet.run(1, "");

        registry = vm.parseJsonAddress(manifest, ".registry");
        factory = vm.parseJsonAddress(manifest, ".factory");
        executor = vm.parseJsonAddress(manifest, ".executor");
        usds = vm.parseJsonAddress(manifest, ".tokens.USDS");
        wbtc = vm.parseJsonAddress(manifest, ".tokens.WBTC");
    }

    function testGovernanceStatusAssetsWalletsPauseAndUpgrades() public {
        string memory beforeJson = govern.status(registry, factory, executor);
        address beforeRegImpl = vm.parseJsonAddress(beforeJson, ".registry_implementation");
        address beforeFacImpl = vm.parseJsonAddress(beforeJson, ".factory_implementation");
        address owner = vm.parseJsonAddress(beforeJson, ".owner");

        // Deny USDS & WBTC, then export Safe batch for stablecoin-only sync.
        govern.setAsset(registry, executor, usds, false, false);
        govern.setAsset(registry, executor, wbtc, false, false);
        assertFalse(WalletRegistry(registry).allowedAssets(usds));
        assertFalse(WalletRegistry(registry).allowedAssets(wbtc));

        string memory approvals = govern.syncAssets(registry, executor, 1, "USDC,USDT,USDT0,USDS,DAI", manifest, true);
        assertEq(vm.parseJsonString(approvals, ".version"), "1.0");
        assertEq(vm.parseJsonString(approvals, ".chainId"), "31337");
        assertEq(vm.parseJsonAddress(approvals, ".meta.createdFromSafeAddress"), owner);
        assertEq(vm.parseJsonAddress(approvals, ".transactions[0].to"), registry);
        assertEq(
            vm.parseJsonBytes(approvals, ".transactions[0].data"), abi.encodeCall(WalletRegistry.setAsset, (usds, true))
        );
        // Safe export must not mutate on-chain state.
        assertFalse(WalletRegistry(registry).allowedAssets(usds));

        // Direct sync enables USDS and leaves WBTC denied.
        govern.syncAssets(registry, executor, 1, "USDC,USDT,USDT0,USDS,DAI", manifest, false);
        assertTrue(WalletRegistry(registry).allowedAssets(usds));
        assertFalse(WalletRegistry(registry).allowedAssets(wbtc));

        // Safe batch for wallets set leaves current wallets unchanged, direct call updates them.
        address[] memory nextWallets = new address[](1);
        nextWallets[0] = 0x70997970C51812dc3A010C7d01b50e0d17dc79C8;
        string memory walletBatch = govern.setWallets(registry, factory, executor, nextWallets, false, true);
        assertEq(vm.parseJsonAddress(walletBatch, ".transactions[0].to"), registry);
        assertEq(WalletRegistry(registry).wallets().length, 2);

        govern.setWallets(registry, factory, executor, nextWallets, false, false);
        assertEq(WalletRegistry(registry).wallets().length, 1);
        assertEq(WalletRegistry(registry).wallets()[0], nextWallets[0]);

        // Pause and resume.
        govern.setPaused(registry, executor, true, false);
        assertTrue(WalletRegistry(registry).paused());
        govern.setPaused(registry, executor, false, false);
        assertFalse(WalletRegistry(registry).paused());

        // Safe export for registry & factory upgrades.
        string memory regSafe = govern.upgradeRegistry(registry, executor, beforeRegImpl, true);
        assertEq(vm.parseJsonAddress(regSafe, ".transactions[0].to"), registry);
        string memory facSafe = govern.upgradeFactory(registry, factory, executor, beforeFacImpl, true);
        assertEq(vm.parseJsonAddress(facSafe, ".transactions[0].to"), factory);

        // Direct upgrades deploy fresh implementations and swap proxy slots independently.
        govern.upgradeRegistry(registry, executor, address(0), false);
        string memory midJson = govern.status(registry, factory, executor);
        address midRegImpl = vm.parseJsonAddress(midJson, ".registry_implementation");
        assertTrue(midRegImpl != beforeRegImpl);
        assertEq(vm.parseJsonAddress(midJson, ".factory_implementation"), beforeFacImpl);

        govern.upgradeFactory(registry, factory, executor, address(0), false);
        string memory afterJson = govern.status(registry, factory, executor);
        assertEq(vm.parseJsonAddress(afterJson, ".registry"), registry);
        assertEq(vm.parseJsonAddress(afterJson, ".factory"), factory);
        assertEq(vm.parseJsonAddress(afterJson, ".registry_implementation"), midRegImpl);
        assertTrue(vm.parseJsonAddress(afterJson, ".factory_implementation") != beforeFacImpl);
    }

    function testLiveDelegatedWalletRequiresExplicitOverride() public {
        vm.chainId(1);
        address delegated = makeAddr("delegatedWallet");
        vm.etch(delegated, hex"ef01001122334455667788990011223344556677889900");

        address[] memory wallets = new address[](1);
        wallets[0] = delegated;

        vm.expectRevert("Wallet has EIP-7702 delegation; pass allowDelegated=true after review");
        govern.setWallets(registry, factory, executor, wallets, false, true);

        string memory batch = govern.setWallets(registry, factory, executor, wallets, true, true);
        assertEq(vm.parseJsonAddress(batch, ".transactions[0].to"), registry);
    }

    function testTwoStepOwnershipTransferAndExecutorGuard() public {
        address nextOwner = makeAddr("nextOwner");

        vm.expectRevert("The online executor cannot own the registry");
        govern.transferOwnership(registry, executor, executor, false);

        govern.transferOwnership(registry, executor, nextOwner, false);
        assertEq(WalletRegistry(registry).pendingOwner(), nextOwner);

        govern.acceptOwnership(registry, executor, false);
        assertEq(WalletRegistry(registry).owner(), nextOwner);
        assertEq(WalletRegistry(registry).pendingOwner(), address(0));
    }
}
