// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Test} from "forge-std/Test.sol";
import {WalletRegistry, RegistryProxy, ReceiverDeployer, PaymentFactory, RillProxy} from "../src/RillPay.sol";
import {TestToken} from "./mocks/TestToken.sol";
import {TestRegistryV2} from "./mocks/TestUpgrade.sol";

contract RillPayHandler is Test {
    WalletRegistry public immutable registry;
    ReceiverDeployer public immutable deployer;
    PaymentFactory public immutable factory;
    TestToken public immutable usdc;
    TestToken public immutable usdt;
    address public immutable owner;

    address payable[] public treasuryPool;
    bytes32[] public salts;
    mapping(bytes32 => address) public initialPrediction;

    uint256 public totalEthDeposited;
    uint256 public totalUsdcDeposited;
    uint256 public totalUsdtDeposited;

    constructor(
        WalletRegistry registry_,
        ReceiverDeployer deployer_,
        PaymentFactory factory_,
        TestToken usdc_,
        TestToken usdt_,
        address owner_,
        address payable[] memory pool_
    ) {
        registry = registry_;
        deployer = deployer_;
        factory = factory_;
        usdc = usdc_;
        usdt = usdt_;
        owner = owner_;

        for (uint256 i; i < pool_.length; ++i) {
            treasuryPool.push(pool_[i]);
        }
        for (uint256 i; i < 8; ++i) {
            bytes32 salt = keccak256(abi.encode("invariant-salt", i));
            salts.push(salt);
            initialPrediction[salt] = deployer.predict(salt);
        }
    }

    function depositEth(uint256 saltIdx, uint96 amount) external {
        bytes32 salt = salts[saltIdx % salts.length];
        uint256 amt = bound(uint256(amount), 1, 5 ether);
        address payable receiver = payable(deployer.predict(salt));
        vm.deal(address(this), amt);
        (bool ok,) = receiver.call{value: amt}("");
        require(ok, "ETH transfer failed");
        totalEthDeposited += amt;
    }

    function depositToken(uint256 saltIdx, bool useUsdt, uint96 amount) external {
        bytes32 salt = salts[saltIdx % salts.length];
        TestToken token = useUsdt ? usdt : usdc;
        uint256 availableBal = token.balanceOf(owner);
        if (availableBal == 0) return;
        uint256 amt = bound(uint256(amount), 1, availableBal > 10_000 ? 10_000 : availableBal);
        address receiver = deployer.predict(salt);
        vm.prank(owner);
        require(token.transfer(receiver, amt), "ERC20 transfer failed");
        if (useUsdt) totalUsdtDeposited += amt;
        else totalUsdcDeposited += amt;
    }

    function sweepOne(uint256 saltIdx, uint8 assetKind) external {
        bytes32 salt = salts[saltIdx % salts.length];
        address asset = _assetFor(assetKind);
        try deployer.sweep(salt, asset) {} catch {}
    }

    function sweepBatch(uint8 mask, uint8 assetKind) external {
        uint256 count;
        for (uint256 i; i < salts.length; ++i) {
            if (((mask >> i) & 1) == 1) ++count;
        }
        if (count == 0) return;

        PaymentFactory.Request[] memory reqs = new PaymentFactory.Request[](count);
        uint256 k;
        for (uint256 i; i < salts.length; ++i) {
            if (((mask >> i) & 1) == 1) {
                reqs[k++] =
                    PaymentFactory.Request({salt: salts[i], asset: _assetFor(uint8((uint256(assetKind) + i) % 3))});
            }
        }
        try factory.batchSweep(reqs) {} catch {}
    }

    function rotateWallets(uint8 mask) external {
        uint256 poolLen = treasuryPool.length;
        uint256 count;
        for (uint256 i; i < poolLen; ++i) {
            if (((mask >> i) & 1) == 1) ++count;
        }
        if (count == 0) count = 1;

        address payable[] memory next = new address payable[](count);
        uint256 k;
        for (uint256 i; i < poolLen && k < count; ++i) {
            if (((mask >> i) & 1) == 1) next[k++] = treasuryPool[i];
        }
        if (k == 0) next[0] = treasuryPool[0];

        vm.prank(owner);
        registry.setWallets(next);
    }

    function setPaused(bool paused_) external {
        vm.prank(owner);
        registry.setPaused(paused_);
    }

    function toggleAsset(uint8 assetKind, bool enabled) external {
        address asset = _assetFor(assetKind);
        vm.prank(owner);
        registry.setAsset(asset, enabled);
    }

    function upgradeRegistry() external {
        vm.startPrank(owner);
        TestRegistryV2 nextLogic = new TestRegistryV2();
        registry.upgradeToAndCall(address(nextLogic), "");
        vm.stopPrank();
    }

    function upgradeFactory() external {
        vm.startPrank(owner);
        PaymentFactory nextLogic = new PaymentFactory();
        factory.upgradeToAndCall(address(nextLogic), "");
        vm.stopPrank();
    }

    function saltCount() external view returns (uint256) {
        return salts.length;
    }

    function poolCount() external view returns (uint256) {
        return treasuryPool.length;
    }

    function _assetFor(uint8 kind) internal view returns (address) {
        uint256 mod = uint256(kind) % 3;
        if (mod == 0) return address(0);
        if (mod == 1) return address(usdc);
        return address(usdt);
    }
}

contract RillPayInvariantTest is Test {
    address internal owner = makeAddr("owner");
    WalletRegistry internal registry;
    ReceiverDeployer internal deployer;
    PaymentFactory internal factory;
    TestToken internal usdc;
    TestToken internal usdt;
    RillPayHandler internal handler;

    function setUp() public {
        vm.startPrank(owner);
        WalletRegistry registryLogic = new WalletRegistry();
        registry = WalletRegistry(address(new RegistryProxy(address(registryLogic), owner)));
        deployer = new ReceiverDeployer(registry);
        PaymentFactory factoryLogic = new PaymentFactory();
        factory = PaymentFactory(address(new RillProxy(address(factoryLogic), deployer)));

        address payable[] memory pool = new address payable[](5);
        for (uint256 i; i < 5; ++i) {
            pool[i] = payable(address(uint160(0x5000 + i)));
        }
        registry.setWallets(pool);

        usdc = new TestToken("USDC", 6);
        usdt = new TestToken("USDT", 6);
        registry.setAsset(address(usdc), true);
        registry.setAsset(address(usdt), true);
        vm.stopPrank();

        handler = new RillPayHandler(registry, deployer, factory, usdc, usdt, owner, pool);
        targetContract(address(handler));
    }

    function invariant_FundConservationOnlyTreasuriesAndReceiversHoldFunds() public view {
        uint256 ethInPool;
        uint256 usdcInPool;
        uint256 usdtInPool;
        uint256 poolLen = handler.poolCount();
        for (uint256 i; i < poolLen; ++i) {
            address w = handler.treasuryPool(i);
            ethInPool += w.balance;
            usdcInPool += usdc.balanceOf(w);
            usdtInPool += usdt.balanceOf(w);
        }

        uint256 ethInReceivers;
        uint256 usdcInReceivers;
        uint256 usdtInReceivers;
        uint256 saltLen = handler.saltCount();
        for (uint256 i; i < saltLen; ++i) {
            address r = deployer.predict(handler.salts(i));
            ethInReceivers += r.balance;
            usdcInReceivers += usdc.balanceOf(r);
            usdtInReceivers += usdt.balanceOf(r);
        }

        assertEq(ethInPool + ethInReceivers, handler.totalEthDeposited());
        assertEq(usdcInPool + usdcInReceivers, handler.totalUsdcDeposited());
        assertEq(usdtInPool + usdtInReceivers, handler.totalUsdtDeposited());
    }

    function invariant_ReceiverPredictionsNeverMove() public view {
        uint256 saltLen = handler.saltCount();
        for (uint256 i; i < saltLen; ++i) {
            bytes32 salt = handler.salts(i);
            assertEq(deployer.predict(salt), handler.initialPrediction(salt));
        }
    }

    function invariant_PausedRegistryDisablesAvailability() public view {
        if (registry.paused()) {
            assertFalse(registry.ready());
            assertFalse(registry.available(address(0)));
            assertFalse(registry.available(address(usdc)));
            assertFalse(registry.available(address(usdt)));
        }
    }

    function invariant_CoreLinksAndOwnerRemainIntact() public view {
        assertEq(registry.owner(), owner);
        assertEq(address(factory.deployer()), address(deployer));
        assertEq(address(deployer.registry()), address(registry));
    }
}
