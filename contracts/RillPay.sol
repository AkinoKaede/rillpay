// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {Clones} from "@openzeppelin/contracts/proxy/Clones.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts/proxy/utils/UUPSUpgradeable.sol";
import {ERC1967Proxy} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol";
import {Initializable} from "@openzeppelin/contracts/proxy/utils/Initializable.sol";
import {Ownable2StepUpgradeable} from "@openzeppelin/contracts-upgradeable/access/Ownable2StepUpgradeable.sol";
import {PausableUpgradeable} from "@openzeppelin/contracts-upgradeable/utils/PausableUpgradeable.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";
import {Address} from "@openzeppelin/contracts/utils/Address.sol";
import {IERC20, SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";

/// Recognized through the minimal clones and both proxies.
abstract contract RillComponent {
    function rillPayComponent() external pure returns (bytes4) {
        return RillComponent.rillPayComponent.selector;
    }
}

/// Both proxies use ERC-1967. Distinguish their implementations before a UUPS upgrade.
abstract contract RillUUPS is Initializable, UUPSUpgradeable, RillComponent {
    constructor() { _disableInitializers(); }

    function upgradeKind() public pure virtual returns (bytes32);

    function _checkKind(address next) internal pure {
        require(RillUUPS(next).upgradeKind() == upgradeKind(), "Wrong implementation kind");
    }
}

/// All receivers on this chain use the same set of destinations.
contract WalletRegistry is Ownable2StepUpgradeable, PausableUpgradeable, RillUUPS {
    error RenunciationDisabled();

    /// @custom:storage-location erc7201:rillpay.storage.WalletRegistry
    struct RegistryStorage {
        address payable[] destinations;
        mapping(address => bool) allowedAssets;
    }

    bytes32 private constant REGISTRY_STORAGE =
        0x58847aa8a6b70ef29aa2137e4807815e3744b231eb1ed0edf81226ec44ffb600;

    function _registryStorage() private pure returns (RegistryStorage storage state) {
        assembly ("memory-safe") {
            state.slot := REGISTRY_STORAGE
        }
    }

    event WalletsChanged(address payable[] destinations);
    event AssetChanged(address indexed asset, bool enabled);
    event PauseChanged(bool paused);

    function initialize(address safe) external initializer {
        __Ownable_init(safe);
        __Ownable2Step_init();
        __Pausable_init();
        _registryStorage().allowedAssets[address(0)] = true;
    }

    function upgradeKind() public pure override returns (bytes32) {
        return keccak256("rillpay.WalletRegistry");
    }

    function _authorizeUpgrade(address next) internal view override onlyOwner {
        _checkKind(next);
    }

    // The registry owner also authorizes both upgrades and recovery from pauses.
    function renounceOwnership() public pure override {
        revert RenunciationDisabled();
    }

    function allowedAssets(address token) public view returns (bool) {
        return _registryStorage().allowedAssets[token];
    }

    function validDestination(address wallet) public view returns (bool) {
        if (wallet == address(0) || wallet == address(this) || allowedAssets(wallet)) return false;
        if (wallet.code.length == 0) return true;
        (bool ok, bytes memory data) = wallet.staticcall{gas: 30000}(
            abi.encodeCall(RillComponent.rillPayComponent, ())
        );
        return !ok || data.length != 32 || bytes4(data) != RillComponent.rillPayComponent.selector;
    }

    function setWallets(address payable[] calldata wallets_) external onlyOwner {
        require(wallets_.length > 0 && wallets_.length <= 32, "Invalid wallet count");
        for (uint256 i; i < wallets_.length; ++i) {
            address wallet = wallets_[i];
            require(validDestination(wallet), "Invalid destination");
            for (uint256 j; j < i; ++j) {
                require(wallets_[j] != wallet, "Duplicate destination");
            }
        }
        _registryStorage().destinations = wallets_;
        emit WalletsChanged(wallets_);
    }

    function setAsset(address token, bool enabled) external onlyOwner {
        RegistryStorage storage state = _registryStorage();
        if (enabled && token != address(0)) {
            require(token.code.length > 0, "Invalid asset");
            for (uint256 i; i < state.destinations.length; ++i) {
                require(state.destinations[i] != token, "Invalid asset");
            }
            IERC20(token).balanceOf(address(this));
        }
        state.allowedAssets[token] = enabled;
        emit AssetChanged(token, enabled);
    }

    function setPaused(bool value) external onlyOwner {
        if (value != paused()) {
            if (value) _pause();
            else _unpause();
        }
        emit PauseChanged(value);
    }

    function wallets() external view returns (address payable[] memory) {
        return _registryStorage().destinations;
    }

    function ready() public view returns (bool) {
        return !paused() && _registryStorage().destinations.length != 0;
    }

    function available(address asset) external view returns (bool) {
        return ready() && allowedAssets(asset);
    }

    function availability(address[] calldata assets) external view returns (bool[] memory active) {
        active = new bool[](assets.length);
        if (!ready()) return active;
        for (uint256 i; i < assets.length; ++i) active[i] = allowedAssets(assets[i]);
    }

    function resolve(address receiver, address asset) external view whenNotPaused returns (address payable) {
        address payable[] storage destinations = _registryStorage().destinations;
        uint256 count = destinations.length;
        require(allowedAssets(asset) && count != 0, "Unavailable");
        uint256 index = uint256(keccak256(abi.encode(receiver, asset))) % count;
        return destinations[index];
    }
}

contract RegistryProxy is ERC1967Proxy {
    constructor(address logic, address owner)
        ERC1967Proxy(logic, abi.encodeCall(WalletRegistry.initialize, (owner))) {}
}

/// The registry resolves the recipient at sweep time.
contract Receiver is RillComponent {
    WalletRegistry public immutable registry;
    address private immutable deployer;

    constructor(WalletRegistry registry_) {
        registry = registry_;
        deployer = msg.sender;
    }

    receive() external payable {}

    function sweep(address asset, uint256 amount) external returns (address payable target) {
        require(msg.sender == deployer, "Deployer only");
        target = registry.resolve(address(this), asset);
        require(target != address(this) && target != asset, "Invalid target");
        if (asset == address(0)) {
            Address.sendValue(target, amount);
        } else {
            IERC20 token = IERC20(asset);
            uint256 before = token.balanceOf(target);
            SafeERC20.safeTransfer(token, target, amount);
            require(token.balanceOf(target) == before + amount, "Inexact transfer");
        }
    }
}

contract ReceiverDeployer is ReentrancyGuardTransient, RillComponent {
    address public immutable implementation;
    WalletRegistry public immutable registry;
    event Swept(address indexed receiver, address indexed asset, address recipient, uint256 amount);

    constructor(WalletRegistry registry_) {
        registry = registry_;
        implementation = address(new Receiver(registry_));
    }

    function predict(bytes32 salt) public view returns (address) {
        return Clones.predictDeterministicAddress(implementation, salt, address(this));
    }

    function deployReceiver(bytes32 salt) public returns (address receiver) {
        require(registry.ready(), "Unavailable");
        receiver = predict(salt);
        _deployIfMissing(receiver, salt);
    }

    function _deployIfMissing(address receiver, bytes32 salt) private {
        if (receiver.code.length == 0) {
            Clones.cloneDeterministic(implementation, salt);
        }
    }

    function sweep(bytes32 salt, address asset) external nonReentrant {
        if (asset != address(0)) require(registry.allowedAssets(asset), "Unavailable");
        _sweep(salt, asset);
    }

    function sweepAsset(address asset, bytes32[] calldata salts) external nonReentrant {
        if (asset != address(0)) require(registry.allowedAssets(asset), "Unavailable");
        for (uint256 i; i < salts.length; ++i) {
            _sweep(salts[i], asset);
        }
    }

    function _sweep(bytes32 salt, address asset) private {
        address receiver = predict(salt);
        uint256 balance = asset == address(0) ? receiver.balance : IERC20(asset).balanceOf(receiver);
        if (balance == 0) return;

        // The receiver calls registry.resolve to check pause, destinations and asset on every transfer.
        // A failed check also rolls back the clone creation.
        _deployIfMissing(receiver, salt);
        address target = Receiver(payable(receiver)).sweep(asset, balance);
        emit Swept(receiver, asset, target, balance);
    }
}

contract PaymentFactory is RillUUPS {
    ReceiverDeployer public deployer;
    struct Request { bytes32 salt; address asset; }

    function initialize(ReceiverDeployer deployer_) external initializer {
        require(address(deployer_).code.length != 0, "Missing deployer");
        deployer = deployer_;
    }

    function upgradeKind() public pure override returns (bytes32) {
        return keccak256("rillpay.PaymentFactory");
    }

    function _authorizeUpgrade(address next) internal view override {
        require(msg.sender == deployer.registry().owner(), "Owner only");
        _checkKind(next);
    }

    function batchSweep(Request[] calldata items) external {
        ReceiverDeployer target = deployer;
        for (uint256 start; start < items.length;) {
            address asset = items[start].asset;
            uint256 end = start + 1;
            while (end < items.length && items[end].asset == asset) ++end;
            if (end == start + 1) {
                target.sweep(items[start].salt, asset);
            } else {
                bytes32[] memory salts = new bytes32[](end - start);
                for (uint256 i = start; i < end; ++i) salts[i - start] = items[i].salt;
                target.sweepAsset(asset, salts);
            }
            start = end;
        }
    }
}

contract RillProxy is ERC1967Proxy {
    constructor(address logic, ReceiverDeployer deployer)
        ERC1967Proxy(logic, abi.encodeCall(PaymentFactory.initialize, (deployer))) {}
}
