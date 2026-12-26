// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Test, Vm} from "forge-std/Test.sol";
import {Initializable} from "@openzeppelin/contracts/proxy/utils/Initializable.sol";
import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {PausableUpgradeable} from "@openzeppelin/contracts-upgradeable/utils/PausableUpgradeable.sol";
import {WalletRegistry, RegistryProxy, Receiver, ReceiverDeployer, PaymentFactory, RillProxy} from "../src/RillPay.sol";
import {TestToken, FeeTestToken} from "./mocks/TestToken.sol";
import {TestRegistryV2} from "./mocks/TestUpgrade.sol";

contract RillPayTest is Test {
    bytes32 internal constant IMPLEMENTATION_SLOT = 0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc;

    address internal owner = makeAddr("owner");
    address internal nextOwner = makeAddr("nextOwner");
    address internal other = makeAddr("other");
    address payable internal firstWallet = payable(makeAddr("firstWallet"));
    address payable internal secondWallet = payable(makeAddr("secondWallet"));

    WalletRegistry internal registryLogic;
    WalletRegistry internal registry;
    ReceiverDeployer internal deployer;
    PaymentFactory internal factoryLogic;
    PaymentFactory internal factory;
    TestToken internal usdc;

    function setUp() public {
        vm.startPrank(owner);
        registryLogic = new WalletRegistry();
        RegistryProxy registryProxy = new RegistryProxy(address(registryLogic), owner);
        registry = WalletRegistry(address(registryProxy));

        deployer = new ReceiverDeployer(registry);

        factoryLogic = new PaymentFactory();
        RillProxy factoryProxy = new RillProxy(address(factoryLogic), deployer);
        factory = PaymentFactory(address(factoryProxy));

        address payable[] memory initialWallets = new address payable[](2);
        initialWallets[0] = firstWallet;
        initialWallets[1] = secondWallet;
        registry.setWallets(initialWallets);

        usdc = new TestToken("USDC", 6);
        registry.setAsset(address(usdc), true);
        vm.stopPrank();
    }

    function _implementationOf(address proxy) internal view returns (address) {
        return address(uint160(uint256(vm.load(proxy, IMPLEMENTATION_SLOT))));
    }

    function _predictOffchain(address deployerAddr, bytes32 salt) internal pure returns (address) {
        address impl = vm.computeCreateAddress(deployerAddr, 1);
        bytes memory cloneInitCode =
            abi.encodePacked(hex"3d602d80600a3d3981f3363d3d373d3d3d363d73", impl, hex"5af43d82803e903d91602b57fd5bf3");
        return address(
            uint160(uint256(keccak256(abi.encodePacked(bytes1(0xff), deployerAddr, salt, keccak256(cloneInitCode)))))
        );
    }

    function test_RegistryStorageSlotMatchesErc7201Formula() public pure {
        bytes32 expected =
            keccak256(abi.encode(uint256(keccak256("rillpay.storage.WalletRegistry")) - 1)) & ~bytes32(uint256(0xff));
        assertEq(expected, 0x58847aa8a6b70ef29aa2137e4807815e3744b231eb1ed0edf81226ec44ffb600);
    }

    function test_RegistryHandoverTransfersFactoryUpgradeAuthority() public {
        vm.prank(owner);
        PaymentFactory nextLogic = new PaymentFactory();

        address receiver = deployer.predict(bytes32(0));
        assertTrue(registry.allowedAssets(address(0)));

        vm.prank(other);
        vm.expectRevert("Unavailable");
        deployer.sweep(bytes32(0), other);

        vm.prank(owner);
        vm.expectRevert(WalletRegistry.RenunciationDisabled.selector);
        registry.renounceOwnership();

        vm.startPrank(owner);
        registry.transferOwnership(other);
        registry.transferOwnership(address(0));
        assertEq(registry.pendingOwner(), address(0));

        registry.transferOwnership(nextOwner);
        assertEq(registry.owner(), owner);
        assertEq(registry.pendingOwner(), nextOwner);
        vm.stopPrank();

        vm.prank(other);
        vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, other));
        registry.acceptOwnership();

        vm.prank(nextOwner);
        vm.expectRevert("Owner only");
        factory.upgradeToAndCall(address(nextLogic), "");

        uint256 snap = vm.snapshotState();
        vm.prank(owner);
        factory.upgradeToAndCall(address(nextLogic), "");
        vm.revertToState(snap);

        vm.prank(nextOwner);
        registry.acceptOwnership();
        assertEq(registry.owner(), nextOwner);
        assertEq(registry.pendingOwner(), address(0));

        vm.prank(owner);
        vm.expectRevert("Owner only");
        factory.upgradeToAndCall(address(nextLogic), "");

        vm.prank(owner);
        vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, owner));
        registry.setPaused(true);

        vm.prank(nextOwner);
        registry.setPaused(true);
        vm.expectRevert(PausableUpgradeable.EnforcedPause.selector);
        registry.resolve(receiver, address(0));

        vm.prank(nextOwner);
        registry.setPaused(false);
        registry.resolve(receiver, address(0));

        vm.prank(nextOwner);
        factory.upgradeToAndCall(address(nextLogic), "");
        assertEq(address(factory.deployer()), address(deployer));
        assertEq(deployer.predict(bytes32(0)), receiver);
    }

    function test_CompactSweepPreservesRoutingSkipsEmptyAndCostsLessThanFactory() public {
        address asset = address(usdc);
        bytes32[] memory salts = new bytes32[](2);
        salts[0] = bytes32(0);
        salts[1] = keccak256("second");
        bytes32 emptySalt = keccak256("empty");

        address[] memory receivers = new address[](2);
        for (uint256 i; i < salts.length; ++i) {
            receivers[i] = deployer.predict(salts[i]);
            vm.prank(owner);
            assertTrue(usdc.transfer(receivers[i], 100));
        }

        vm.prank(owner);
        registry.setPaused(true);
        assertFalse(registry.available(asset));
        address[] memory queryAssets = new address[](2);
        queryAssets[0] = asset;
        queryAssets[1] = address(0);
        bool[] memory avail = registry.availability(queryAssets);
        assertFalse(avail[0]);
        assertFalse(avail[1]);

        vm.prank(other);
        vm.expectRevert(PausableUpgradeable.EnforcedPause.selector);
        deployer.sweepAsset(asset, salts);

        vm.startPrank(owner);
        registry.setPaused(false);
        registry.setAsset(asset, false);
        vm.stopPrank();

        avail = registry.availability(queryAssets);
        assertFalse(avail[0]);
        assertTrue(avail[1]);

        vm.prank(other);
        vm.expectRevert("Unavailable");
        deployer.sweepAsset(asset, salts);

        vm.prank(owner);
        registry.setAsset(asset, true);

        PaymentFactory.Request[] memory requests = new PaymentFactory.Request[](2);
        requests[0] = PaymentFactory.Request({salt: salts[0], asset: asset});
        requests[1] = PaymentFactory.Request({salt: salts[1], asset: asset});

        uint256 snap = vm.snapshotState();
        vm.prank(other);
        uint256 gasBeforeBatch = gasleft();
        factory.batchSweep(requests);
        uint256 batchGas = gasBeforeBatch - gasleft();
        vm.revertToState(snap);

        vm.recordLogs();
        vm.prank(other);
        uint256 gasBeforeCompact = gasleft();
        deployer.sweepAsset(asset, salts);
        uint256 compactGas = gasBeforeCompact - gasleft();
        assertLt(compactGas, batchGas);

        Vm.Log[] memory logs = vm.getRecordedLogs();
        bytes32 sweptSig = keccak256("Swept(address,address,address,uint256)");
        uint256 sweptCount;
        for (uint256 i; i < logs.length; ++i) {
            if (logs[i].emitter == address(deployer) && logs[i].topics[0] == sweptSig) {
                address loggedReceiver = address(uint160(uint256(logs[i].topics[1])));
                address loggedAsset = address(uint160(uint256(logs[i].topics[2])));
                (address recipient, uint256 amount) = abi.decode(logs[i].data, (address, uint256));
                assertEq(loggedReceiver, receivers[sweptCount]);
                assertEq(loggedAsset, asset);
                assertEq(recipient, registry.resolve(receivers[sweptCount], asset));
                assertEq(amount, 100);
                assertEq(usdc.balanceOf(receivers[sweptCount]), 0);
                ++sweptCount;
            }
        }
        assertEq(sweptCount, receivers.length);

        vm.prank(owner);
        assertTrue(usdc.transfer(receivers[0], 5));

        bytes32[] memory repeatSalts = new bytes32[](4);
        repeatSalts[0] = emptySalt;
        repeatSalts[1] = salts[0];
        repeatSalts[2] = salts[1];
        repeatSalts[3] = bytes32(0);

        vm.recordLogs();
        vm.prank(other);
        deployer.sweepAsset(asset, repeatSalts);
        Vm.Log[] memory repeatLogs = vm.getRecordedLogs();

        assertEq(deployer.predict(emptySalt).code.length, 0);
        assertEq(usdc.balanceOf(receivers[0]), 0);

        uint256 deployerLogCount;
        for (uint256 i; i < repeatLogs.length; ++i) {
            if (repeatLogs[i].emitter == address(deployer)) ++deployerLogCount;
        }
        assertEq(deployerLogCount, 1);
    }

    function test_WalletChangesPreserveReceiverAddresses() public {
        address beforeAddr = deployer.predict(bytes32(0));
        vm.prank(other);
        deployer.deployReceiver(bytes32(0));

        address payable[] memory destinations = new address payable[](1);
        destinations[0] = payable(nextOwner);

        vm.prank(other);
        vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, other));
        registry.setWallets(destinations);

        address payable[] memory emptyWallets = new address payable[](0);
        vm.prank(owner);
        vm.expectRevert("Invalid wallet count");
        registry.setWallets(emptyWallets);

        address payable[] memory zeroWallet = new address payable[](1);
        zeroWallet[0] = payable(address(0));
        vm.prank(owner);
        vm.expectRevert("Invalid destination");
        registry.setWallets(zeroWallet);

        address payable[] memory dupWallets = new address payable[](2);
        dupWallets[0] = payable(nextOwner);
        dupWallets[1] = payable(nextOwner);
        vm.prank(owner);
        vm.expectRevert("Duplicate destination");
        registry.setWallets(dupWallets);

        address payable[] memory tooMany = new address payable[](33);
        for (uint256 i; i < 33; ++i) {
            tooMany[i] = payable(address(uint160(0x1000 + i)));
        }
        vm.prank(owner);
        vm.expectRevert("Invalid wallet count");
        registry.setWallets(tooMany);

        vm.prank(owner);
        registry.setWallets(destinations);
        address payable[] memory stored = registry.wallets();
        assertEq(stored.length, 1);
        assertEq(stored[0], nextOwner);
        assertTrue(registry.ready());
        assertEq(deployer.predict(bytes32(0)), beforeAddr);

        address afterAddr = deployer.predict(keccak256("new"));
        assertEq(registry.resolve(beforeAddr, address(0)), nextOwner);
        assertEq(registry.resolve(afterAddr, address(0)), nextOwner);
    }

    function test_TenDistinctWalletsRouteByReceiverAndAsset() public {
        address asset = address(usdc);
        bytes32 deployedSalt = keccak256("deployed");
        address clone = deployer.predict(deployedSalt);
        vm.prank(owner);
        deployer.deployReceiver(deployedSalt);

        address[8] memory forbidden = [
            asset,
            address(registry),
            address(deployer),
            address(factory),
            deployer.implementation(),
            _implementationOf(address(registry)),
            _implementationOf(address(factory)),
            clone
        ];

        for (uint256 i; i < forbidden.length; ++i) {
            assertFalse(registry.validDestination(forbidden[i]));
            address payable[] memory single = new address payable[](1);
            single[0] = payable(forbidden[i]);
            vm.prank(owner);
            vm.expectRevert("Invalid destination");
            registry.setWallets(single);
        }

        address payable[] memory wallets = new address payable[](10);
        for (uint256 i; i < 10; ++i) {
            wallets[i] = payable(address(uint160(0x2000 + i)));
        }
        vm.prank(owner);
        registry.setWallets(wallets);

        bytes32[] memory salts = new bytes32[](16);
        address[] memory expectedTargets = new address[](16);
        for (uint256 i; i < 16; ++i) {
            salts[i] = keccak256(abi.encodePacked("payment ", vm.toString(i)));
            address receiver = deployer.predict(salts[i]);
            expectedTargets[i] = wallets[uint256(keccak256(abi.encode(receiver, asset))) % 10];
            vm.prank(owner);
            assertTrue(usdc.transfer(receiver, 100));
        }

        vm.recordLogs();
        vm.prank(owner);
        deployer.sweepAsset(asset, salts);

        Vm.Log[] memory logs = vm.getRecordedLogs();
        bytes32 sweptSig = keccak256("Swept(address,address,address,uint256)");
        uint256 idx;
        for (uint256 i; i < logs.length; ++i) {
            if (logs[i].emitter == address(deployer) && logs[i].topics[0] == sweptSig) {
                (address recipient, uint256 amount) = abi.decode(logs[i].data, (address, uint256));
                assertEq(recipient, expectedTargets[idx]);
                assertEq(amount, 100);
                ++idx;
            }
        }
        assertEq(idx, 16);

        vm.prank(owner);
        vm.expectRevert("Deployer only");
        Receiver(payable(clone)).sweep(asset, 1);
    }

    function test_FeeOnTransferRevertsWithoutDeployingClone() public {
        vm.startPrank(owner);
        FeeTestToken feeToken = new FeeTestToken();
        registry.setAsset(address(feeToken), true);
        bytes32 salt = keccak256("fee");
        address receiver = deployer.predict(salt);
        assertTrue(feeToken.transfer(receiver, 100));
        vm.stopPrank();

        assertEq(feeToken.balanceOf(receiver), 99);

        vm.prank(owner);
        vm.expectRevert("Inexact transfer");
        deployer.sweep(salt, address(feeToken));

        assertEq(feeToken.balanceOf(receiver), 99);
        assertEq(receiver.code.length, 0);
    }

    function test_MixedBatchRoutesFullBalancesAndAcceptsSecondNativePayment() public {
        address asset = address(usdc);
        bytes32 salt = keccak256("mixed");
        address payable receiver = payable(deployer.predict(salt));
        vm.deal(owner, 1 ether);

        PaymentFactory.Request[] memory requests = new PaymentFactory.Request[](2);
        requests[0] = PaymentFactory.Request({salt: salt, asset: asset});
        requests[1] = PaymentFactory.Request({salt: salt, asset: address(0)});

        bytes32 sweptSig = keccak256("Swept(address,address,address,uint256)");
        for (uint256 round; round < 2; ++round) {
            vm.startPrank(owner);
            assertTrue(usdc.transfer(receiver, 42));
            (bool ok,) = receiver.call{value: 100}("");
            assertTrue(ok);
            vm.stopPrank();

            if (round == 1) {
                assertGt(receiver.code.length, 0);
            }

            vm.recordLogs();
            vm.prank(other);
            factory.batchSweep(requests);

            Vm.Log[] memory logs = vm.getRecordedLogs();
            uint256 count;
            for (uint256 i; i < logs.length; ++i) {
                if (logs[i].emitter == address(deployer) && logs[i].topics[0] == sweptSig) {
                    address loggedAsset = address(uint160(uint256(logs[i].topics[2])));
                    (address recipient, uint256 amount) = abi.decode(logs[i].data, (address, uint256));
                    assertEq(loggedAsset, requests[count].asset);
                    assertEq(amount, count == 0 ? 42 : 100);
                    assertEq(recipient, registry.resolve(receiver, requests[count].asset));
                    ++count;
                }
            }
            assertEq(count, 2);
            assertEq(receiver.balance, 0);
            assertEq(usdc.balanceOf(receiver), 0);
        }
    }

    function test_RegistryUpgradePreservesGovernanceRoutingAndExistingReceivers() public {
        address currentRegistryLogic = _implementationOf(address(registry));
        address currentFactoryLogic = _implementationOf(address(factory));

        vm.prank(other);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        registry.initialize(other);

        vm.prank(other);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        WalletRegistry(currentRegistryLogic).initialize(other);

        vm.prank(owner);
        vm.expectRevert("Wrong implementation kind");
        registry.upgradeToAndCall(currentFactoryLogic, "");

        vm.prank(owner);
        vm.expectRevert("Wrong implementation kind");
        factory.upgradeToAndCall(currentRegistryLogic, "");

        bytes32 salt = keccak256("existing receiver");
        address receiver = _predictOffchain(address(deployer), salt);
        assertEq(deployer.predict(salt), receiver);
        assertEq(receiver.code.length, 0);

        vm.prank(other);
        deployer.deployReceiver(salt);
        assertEq(address(Receiver(payable(receiver)).registry()), address(registry));

        vm.startPrank(owner);
        assertTrue(usdc.transfer(receiver, 123));
        address payable[] memory onlyOther = new address payable[](1);
        onlyOther[0] = payable(other);
        registry.setWallets(onlyOther);
        registry.setPaused(true);
        registry.transferOwnership(nextOwner);
        TestRegistryV2 v2 = new TestRegistryV2();
        vm.stopPrank();

        bytes memory initData = abi.encodeCall(TestRegistryV2.initializeV2, ());
        vm.prank(nextOwner);
        vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, nextOwner));
        registry.upgradeToAndCall(address(v2), initData);

        vm.prank(owner);
        registry.upgradeToAndCall(address(v2), initData);

        assertEq(TestRegistryV2(address(registry)).revision(), 2);
        assertEq(registry.owner(), owner);
        assertEq(registry.pendingOwner(), nextOwner);
        assertTrue(registry.paused());
        assertEq(registry.wallets()[0], other);
        assertTrue(registry.allowedAssets(address(usdc)));
        assertTrue(registry.allowedAssets(address(0)));
        assertEq(_implementationOf(address(factory)), currentFactoryLogic);

        vm.prank(nextOwner);
        registry.acceptOwnership();

        vm.prank(owner);
        vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, owner));
        registry.upgradeToAndCall(currentRegistryLogic, "");

        uint256 snap = vm.snapshotState();
        vm.prank(nextOwner);
        registry.upgradeToAndCall(currentRegistryLogic, "");
        vm.revertToState(snap);

        vm.prank(nextOwner);
        registry.setPaused(false);
        assertEq(deployer.predict(salt), receiver);

        uint256 beforeBal = usdc.balanceOf(other);
        vm.prank(owner);
        deployer.sweep(salt, address(usdc));
        assertEq(usdc.balanceOf(other), beforeBal + 123);
    }

    function testFuzz_PredictMatchesCreate2Formula(bytes32 salt) public view {
        assertEq(deployer.predict(salt), _predictOffchain(address(deployer), salt));
    }

    function testFuzz_ResolveAlwaysSelectsConfiguredDestination(address receiver, address asset, uint8 walletCount)
        public
    {
        uint256 count = bound(uint256(walletCount), 1, 32);
        address payable[] memory wallets = new address payable[](count);
        for (uint256 i; i < count; ++i) {
            wallets[i] = payable(address(uint160(0x3000 + i)));
        }
        vm.prank(owner);
        registry.setWallets(wallets);

        address resolvedAsset = uint160(asset) % 2 == 0 ? address(0) : address(usdc);
        address payable target = registry.resolve(receiver, resolvedAsset);

        bool found;
        for (uint256 i; i < count; ++i) {
            if (wallets[i] == target) {
                found = true;
                break;
            }
        }
        assertTrue(found);
        assertEq(target, wallets[uint256(keccak256(abi.encode(receiver, resolvedAsset))) % count]);
    }

    function testFuzz_SweepNativeAndErc20RoutesExactAmount(bytes32 salt, uint96 ethAmount, uint96 tokenAmount) public {
        uint256 ethDeposit = bound(uint256(ethAmount), 1, 10 ether);
        uint256 tokenDeposit = bound(uint256(tokenAmount), 1, usdc.balanceOf(owner));

        address payable receiver = payable(deployer.predict(salt));
        vm.deal(owner, ethDeposit);
        vm.startPrank(owner);
        (bool ok,) = receiver.call{value: ethDeposit}("");
        assertTrue(ok);
        assertTrue(usdc.transfer(receiver, tokenDeposit));
        vm.stopPrank();

        address payable ethTarget = registry.resolve(receiver, address(0));
        address payable tokenTarget = registry.resolve(receiver, address(usdc));
        uint256 ethBefore = ethTarget.balance;
        uint256 tokenBefore = usdc.balanceOf(tokenTarget);

        vm.prank(other);
        deployer.sweep(salt, address(0));
        vm.prank(other);
        deployer.sweep(salt, address(usdc));

        assertEq(ethTarget.balance, ethBefore + ethDeposit);
        assertEq(usdc.balanceOf(tokenTarget), tokenBefore + tokenDeposit);
        assertEq(receiver.balance, 0);
        assertEq(usdc.balanceOf(receiver), 0);
    }

    function testFuzz_BatchSweepMatchesGroupedSweeps(bytes32 salt1, bytes32 salt2, bytes32 salt3, uint8 assetMask)
        public
    {
        vm.assume(salt1 != salt2 && salt2 != salt3 && salt1 != salt3);

        bytes32[3] memory salts = [salt1, salt2, salt3];
        PaymentFactory.Request[] memory items = new PaymentFactory.Request[](3);
        uint256 totalEth;
        uint256 totalUsdc;

        vm.deal(owner, 3 ether);
        vm.startPrank(owner);
        for (uint256 i; i < 3; ++i) {
            bool isNative = ((assetMask >> i) & 1) == 0;
            address asset = isNative ? address(0) : address(usdc);
            items[i] = PaymentFactory.Request({salt: salts[i], asset: asset});
            address payable receiver = payable(deployer.predict(salts[i]));
            if (isNative) {
                uint256 amt = (i + 1) * 1000;
                (bool ok,) = receiver.call{value: amt}("");
                assertTrue(ok);
                totalEth += amt;
            } else {
                uint256 amt = (i + 1) * 100;
                assertTrue(usdc.transfer(receiver, amt));
                totalUsdc += amt;
            }
        }
        vm.stopPrank();

        uint256 ethBefore = firstWallet.balance + secondWallet.balance;
        uint256 usdcBefore = usdc.balanceOf(firstWallet) + usdc.balanceOf(secondWallet);

        vm.prank(other);
        factory.batchSweep(items);

        assertEq(firstWallet.balance + secondWallet.balance, ethBefore + totalEth);
        assertEq(usdc.balanceOf(firstWallet) + usdc.balanceOf(secondWallet), usdcBefore + totalUsdc);
    }
}
