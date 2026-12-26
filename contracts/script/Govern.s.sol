// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Script, console2} from "forge-std/Script.sol";
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {Ownable2StepUpgradeable} from "@openzeppelin/contracts-upgradeable/access/Ownable2StepUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {WalletRegistry, ReceiverDeployer, PaymentFactory} from "../src/RillPay.sol";

/// @notice On-chain governance and Safe Transaction Builder batch exporter for RillPay.
/// @dev    Use with Foundry native signers (`--ledger`, `--trezor`, `--account`, or
///         Anvil `--unlocked`) to execute directly, or set `exportSafe = true` without
///         `--broadcast` to simulate as the current owner and emit a Safe Transaction
///         Builder v1.0 JSON batch.
contract GovernScript is Script {
    bytes32 internal constant IMPLEMENTATION_SLOT = 0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc;

    struct SafeCall {
        address to;
        bytes data;
    }

    function status(address registry, address factory, address executor) external view returns (string memory json) {
        WalletRegistry reg = WalletRegistry(registry);
        ReceiverDeployer deployer = PaymentFactory(factory).deployer();
        address regImpl = _proxyImplementation(registry);
        address facImpl = _proxyImplementation(factory);
        address payable[] memory wallets = reg.wallets();

        string memory walletsJson = "[";
        for (uint256 i = 0; i < wallets.length; i++) {
            if (i > 0) walletsJson = string.concat(walletsJson, ",");
            walletsJson = string.concat(walletsJson, '"', vm.toString(wallets[i]), '"');
        }
        walletsJson = string.concat(walletsJson, "]");

        json = string.concat(
            '{"chain_id":',
            vm.toString(block.chainid),
            ',"registry":"',
            vm.toString(registry),
            '","deployer":"',
            vm.toString(address(deployer)),
            '","factory":"',
            vm.toString(factory),
            '","registry_implementation":"',
            vm.toString(regImpl),
            '","factory_implementation":"',
            vm.toString(facImpl),
            '","owner":"',
            vm.toString(reg.owner()),
            '","pending_owner":"',
            vm.toString(reg.pendingOwner()),
            '","paused":',
            reg.paused() ? "true" : "false",
            ',"wallets":',
            walletsJson,
            ',"executor":"',
            vm.toString(executor),
            '","executor_balance_wei":"',
            vm.toString(executor.balance),
            '"}'
        );
        console2.log(json);
    }

    function setWallets(
        address registry,
        address factory,
        address executor,
        address[] calldata wallets,
        bool allowDelegated,
        bool exportSafe
    ) external returns (string memory safeBatchJson) {
        address authority = _authority(registry, executor, false);
        require(wallets.length >= 1 && wallets.length <= 32, "Provide 1 to 32 wallets");

        ReceiverDeployer deployer = PaymentFactory(factory).deployer();
        address[6] memory reserved = [
            registry,
            address(deployer),
            factory,
            _proxyImplementation(registry),
            _proxyImplementation(factory),
            deployer.implementation()
        ];

        for (uint256 i = 0; i < wallets.length; i++) {
            address w = wallets[i];
            require(w != address(0), "Zero treasury destination");
            for (uint256 j = 0; j < i; j++) {
                require(wallets[j] != w, "Duplicate destination");
            }
            for (uint256 r = 0; r < reserved.length; r++) {
                require(w != reserved[r], "Reserved treasury destination");
            }
            require(WalletRegistry(registry).validDestination(w), "Invalid treasury destination");
            if (block.chainid != 31337 && !allowDelegated) {
                require(!_isDelegated(w), "Wallet has EIP-7702 delegation; pass allowDelegated=true after review");
            }
        }

        address payable[] memory current = WalletRegistry(registry).wallets();
        bool identical = current.length == wallets.length;
        address payable[] memory payableWallets = new address payable[](wallets.length);
        for (uint256 i = 0; i < wallets.length; i++) {
            payableWallets[i] = payable(wallets[i]);
            if (identical && current[i] != wallets[i]) identical = false;
        }

        SafeCall[] memory calls;
        if (identical) {
            calls = new SafeCall[](0);
        } else {
            calls = new SafeCall[](1);
            calls[0] = SafeCall({to: registry, data: abi.encodeCall(WalletRegistry.setWallets, (payableWallets))});
        }
        return _executeOrExport(authority, calls, exportSafe);
    }

    function syncAssets(
        address registry,
        address executor,
        uint256 catalogChainId,
        string calldata tokenFilter,
        string calldata localManifestJson,
        bool exportSafe
    ) external returns (string memory safeBatchJson) {
        address authority = _authority(registry, executor, false);
        string memory raw = vm.readFile("../resources/asset-seeds.json");
        uint256 assetCount = 0;
        while (vm.keyExistsJson(raw, string.concat(".assets[", vm.toString(assetCount), "]"))) {
            assetCount++;
        }

        string[] memory filters = _splitCsv(tokenFilter);
        for (uint256 f = 0; f < filters.length; f++) {
            bool known = false;
            for (uint256 i = 0; i < assetCount; i++) {
                string memory sym = vm.parseJsonString(raw, string.concat(".assets[", vm.toString(i), "].symbol"));
                if (_eqIgnoreCase(sym, filters[f])) {
                    known = true;
                    break;
                }
            }
            require(known, string.concat("Unknown preset ", filters[f]));
        }

        bool useLocalManifest = bytes(localManifestJson).length > 0;
        address[] memory toEnable = new address[](assetCount);
        uint256 enableCount = 0;
        bool matched = false;

        for (uint256 i = 0; i < assetCount; i++) {
            string memory prefix = string.concat(".assets[", vm.toString(i), "]");
            if (vm.parseJsonUint(raw, string.concat(prefix, ".chain_id")) != catalogChainId) continue;
            string memory symbol = vm.parseJsonString(raw, string.concat(prefix, ".symbol"));
            if (filters.length > 0 && !_matchesAny(symbol, filters)) continue;
            matched = true;

            address token;
            if (keccak256(bytes(vm.parseJsonString(raw, string.concat(prefix, ".kind")))) == keccak256("erc20")) {
                if (useLocalManifest) {
                    token = vm.parseJsonAddress(localManifestJson, string.concat(".tokens['", symbol, "']"));
                } else {
                    token = vm.parseJsonAddress(raw, string.concat(prefix, ".contract"));
                }
                uint256 expectedDecimals = vm.parseJsonUint(raw, string.concat(prefix, ".decimals"));
                require(
                    IERC20Metadata(token).decimals() == expectedDecimals,
                    string.concat("Unexpected decimals for ", symbol)
                );
            } else {
                token = address(0);
            }

            if (!WalletRegistry(registry).allowedAssets(token)) {
                toEnable[enableCount++] = token;
            }
        }
        require(matched, string.concat("No matching presets on ", vm.toString(catalogChainId)));

        SafeCall[] memory calls = new SafeCall[](enableCount);
        for (uint256 i = 0; i < enableCount; i++) {
            calls[i] = SafeCall({to: registry, data: abi.encodeCall(WalletRegistry.setAsset, (toEnable[i], true))});
        }
        return _executeOrExport(authority, calls, exportSafe);
    }

    function setAsset(address registry, address executor, address token, bool enabled, bool exportSafe)
        external
        returns (string memory safeBatchJson)
    {
        address authority = _authority(registry, executor, false);
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: registry, data: abi.encodeCall(WalletRegistry.setAsset, (token, enabled))});
        return _executeOrExport(authority, calls, exportSafe);
    }

    function setPaused(address registry, address executor, bool paused, bool exportSafe)
        external
        returns (string memory safeBatchJson)
    {
        address authority = _authority(registry, executor, false);
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: registry, data: abi.encodeCall(WalletRegistry.setPaused, (paused))});
        return _executeOrExport(authority, calls, exportSafe);
    }

    function transferOwnership(address registry, address executor, address newOwner, bool exportSafe)
        external
        returns (string memory safeBatchJson)
    {
        address authority = _authority(registry, executor, false);
        require(newOwner != address(0), "New owner cannot be zero");
        require(newOwner != executor, "The online executor cannot own the registry");
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: registry, data: abi.encodeCall(Ownable2StepUpgradeable.transferOwnership, (newOwner))});
        return _executeOrExport(authority, calls, exportSafe);
    }

    function acceptOwnership(address registry, address executor, bool exportSafe)
        external
        returns (string memory safeBatchJson)
    {
        address authority = _authority(registry, executor, true);
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: registry, data: abi.encodeCall(Ownable2StepUpgradeable.acceptOwnership, ())});
        return _executeOrExport(authority, calls, exportSafe);
    }

    function upgradeRegistry(address registry, address executor, address implementation, bool exportSafe)
        external
        returns (string memory safeBatchJson)
    {
        address authority = _authority(registry, executor, false);
        address next = implementation;
        if (next == address(0)) {
            require(!exportSafe, "Provide the deployed implementation address");
            vm.startBroadcast(authority);
            next = address(new WalletRegistry());
            WalletRegistry(registry).upgradeToAndCall(next, "");
            vm.stopBroadcast();
            require(_proxyImplementation(registry) == next, "Unexpected implementation after registry upgrade");
            return "";
        }
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: registry, data: abi.encodeCall(UUPSUpgradeable.upgradeToAndCall, (next, ""))});
        safeBatchJson = _executeOrExport(authority, calls, exportSafe);
        if (!exportSafe) {
            require(_proxyImplementation(registry) == next, "Unexpected implementation after registry upgrade");
        }
    }

    function upgradeFactory(
        address registry,
        address factory,
        address executor,
        address implementation,
        bool exportSafe
    ) external returns (string memory safeBatchJson) {
        address authority = _authority(registry, executor, false);
        address next = implementation;
        if (next == address(0)) {
            require(!exportSafe, "Provide the deployed implementation address");
            vm.startBroadcast(authority);
            next = address(new PaymentFactory());
            PaymentFactory(factory).upgradeToAndCall(next, "");
            vm.stopBroadcast();
            require(_proxyImplementation(factory) == next, "Unexpected implementation after factory upgrade");
            return "";
        }
        SafeCall[] memory calls = new SafeCall[](1);
        calls[0] = SafeCall({to: factory, data: abi.encodeCall(UUPSUpgradeable.upgradeToAndCall, (next, ""))});
        safeBatchJson = _executeOrExport(authority, calls, exportSafe);
        if (!exportSafe) {
            require(_proxyImplementation(factory) == next, "Unexpected implementation after factory upgrade");
        }
    }

    function _authority(address registry, address executor, bool accepting) internal view returns (address authority) {
        authority = accepting ? WalletRegistry(registry).pendingOwner() : WalletRegistry(registry).owner();
        require(authority != address(0), "Missing registry signer");
        require(authority != executor, "The online executor cannot manage the registry");
        if (block.chainid != 31337) {
            require(!_isDelegated(authority), "Delegated registry signer");
        }
    }

    function _executeOrExport(address authority, SafeCall[] memory calls, bool exportSafe)
        internal
        returns (string memory safeBatchJson)
    {
        if (exportSafe) {
            uint256 snap = vm.snapshotState();
            vm.startPrank(authority);
            for (uint256 i = 0; i < calls.length; i++) {
                (bool ok, bytes memory ret) = calls[i].to.call(calls[i].data);
                if (!ok) {
                    assembly ("memory-safe") {
                        revert(add(ret, 32), mload(ret))
                    }
                }
            }
            vm.stopPrank();
            vm.revertToState(snap);

            safeBatchJson = _formatSafeBatch(authority, calls);
            console2.log(safeBatchJson);
            return safeBatchJson;
        }

        if (calls.length == 0) return "";
        vm.startBroadcast(authority);
        for (uint256 i = 0; i < calls.length; i++) {
            (bool ok, bytes memory ret) = calls[i].to.call(calls[i].data);
            if (!ok) {
                assembly ("memory-safe") {
                    revert(add(ret, 32), mload(ret))
                }
            }
        }
        vm.stopBroadcast();
        return "";
    }

    function _formatSafeBatch(address safe, SafeCall[] memory calls) internal view returns (string memory) {
        string memory txs = "[";
        for (uint256 i = 0; i < calls.length; i++) {
            if (i > 0) txs = string.concat(txs, ",");
            txs = string.concat(
                txs,
                '{"to":"',
                vm.toString(calls[i].to),
                '","value":"0","data":"',
                vm.toString(calls[i].data),
                '","contractMethod":null,"contractInputsValues":null}'
            );
        }
        txs = string.concat(txs, "]");
        return string.concat(
            '{"version":"1.0","chainId":"',
            vm.toString(block.chainid),
            '","createdAt":',
            vm.toString(block.timestamp * 1000),
            ',"meta":{"name":"RillPay","createdFromSafeAddress":"',
            vm.toString(safe),
            '"},"transactions":',
            txs,
            "}"
        );
    }

    function _proxyImplementation(address proxy) internal view returns (address logic) {
        logic = address(uint160(uint256(vm.load(proxy, IMPLEMENTATION_SLOT))));
        require(logic != address(0), "Missing proxy implementation");
    }

    function _isDelegated(address account) internal view returns (bool) {
        bytes memory code = account.code;
        return code.length >= 3 && code[0] == 0xef && code[1] == 0x01 && code[2] == 0x00;
    }

    function _splitCsv(string memory input) internal pure returns (string[] memory parts) {
        bytes memory raw = bytes(input);
        if (raw.length == 0) return new string[](0);
        uint256 count = 1;
        for (uint256 i = 0; i < raw.length; i++) {
            if (raw[i] == ",") count++;
        }
        parts = new string[](count);
        uint256 start = 0;
        uint256 idx = 0;
        for (uint256 i = 0; i <= raw.length; i++) {
            if (i == raw.length || raw[i] == ",") {
                parts[idx++] = _slice(raw, start, i);
                start = i + 1;
            }
        }
    }

    function _slice(bytes memory raw, uint256 start, uint256 end) internal pure returns (string memory) {
        bytes memory out = new bytes(end - start);
        for (uint256 i = start; i < end; i++) {
            out[i - start] = raw[i];
        }
        return string(out);
    }

    function _matchesAny(string memory symbol, string[] memory filters) internal pure returns (bool) {
        for (uint256 i = 0; i < filters.length; i++) {
            if (_eqIgnoreCase(symbol, filters[i])) return true;
        }
        return false;
    }

    function _eqIgnoreCase(string memory a, string memory b) internal pure returns (bool) {
        bytes memory ba = bytes(a);
        bytes memory bb = bytes(b);
        if (ba.length != bb.length) return false;
        for (uint256 i = 0; i < ba.length; i++) {
            bytes1 ca = ba[i];
            bytes1 cb = bb[i];
            if (ca >= 0x41 && ca <= 0x5a) ca = bytes1(uint8(ca) + 32);
            if (cb >= 0x41 && cb <= 0x5a) cb = bytes1(uint8(cb) + 32);
            if (ca != cb) return false;
        }
        return true;
    }
}
