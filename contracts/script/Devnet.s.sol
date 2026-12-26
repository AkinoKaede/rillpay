// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {Script, console2} from "forge-std/Script.sol";
import {WalletRegistry, RegistryProxy, ReceiverDeployer, PaymentFactory, RillProxy} from "../src/RillPay.sol";
import {TestToken} from "../test/mocks/TestToken.sol";

/// @notice Local Anvil devnet bootstrapper for `scripts/local`.
/// @dev    Deploys core contracts, configures Anvil treasury accounts, deploys ERC-20
///         test tokens from `resources/asset-seeds.json`, and prints the manifest JSON
///         consumed by the RillPay gateway and Playwright tests.
contract DevnetScript is Script {
    uint256 internal constant LOCAL_CHAIN_ID = 31337;
    address internal constant ACCOUNT = 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266;
    address internal constant FIRST_WALLET = 0x70997970C51812dc3A010C7d01b50e0d17dc79C8;
    address internal constant SECOND_WALLET = 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC;
    address internal constant EXECUTOR = 0x90F79bf6EB2c4f870365E785982E1f101E93b906;
    address internal constant PAYER = 0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65;

    function run(uint256 catalogChainId, string calldata existingManifestJson)
        external
        returns (string memory manifestJson, address predicted)
    {
        require(block.chainid == LOCAL_CHAIN_ID, "Local Anvil required");

        WalletRegistry registry;
        ReceiverDeployer deployer;
        PaymentFactory factory;
        bool hasExisting = bytes(existingManifestJson).length > 0;

        if (hasExisting) {
            address existingRegistry = vm.parseJsonAddress(existingManifestJson, ".registry");
            address existingDeployer = vm.parseJsonAddress(existingManifestJson, ".deployer");
            address existingFactory = vm.parseJsonAddress(existingManifestJson, ".factory");
            require(existingFactory.code.length > 0, "Anvil state missing. Restore the matching devnet directory.");
            registry = WalletRegistry(existingRegistry);
            deployer = ReceiverDeployer(existingDeployer);
            factory = PaymentFactory(existingFactory);
            registry.upgradeKind();
        } else {
            require(vm.getNonce(ACCOUNT) == 0, "Existing local chain is missing manifest");
            vm.startBroadcast(ACCOUNT);
            WalletRegistry registryLogic = new WalletRegistry();
            registry = WalletRegistry(address(new RegistryProxy(address(registryLogic), ACCOUNT)));
            deployer = new ReceiverDeployer(registry);
            PaymentFactory factoryLogic = new PaymentFactory();
            factory = PaymentFactory(address(new RillProxy(address(factoryLogic), deployer)));

            address payable[] memory wallets = new address payable[](2);
            wallets[0] = payable(FIRST_WALLET);
            wallets[1] = payable(SECOND_WALLET);
            registry.setWallets(wallets);
            vm.stopBroadcast();
        }

        string memory raw = vm.readFile("../resources/asset-seeds.json");

        string memory tokensJson = "{";
        bool firstToken = true;
        for (uint256 i = 0; vm.keyExistsJson(raw, string.concat(".assets[", vm.toString(i), "]")); i++) {
            string memory prefix = string.concat(".assets[", vm.toString(i), "]");
            if (vm.parseJsonUint(raw, string.concat(prefix, ".chain_id")) != catalogChainId) {
                continue;
            }
            if (keccak256(bytes(vm.parseJsonString(raw, string.concat(prefix, ".kind")))) != keccak256("erc20")) {
                continue;
            }
            string memory symbol = vm.parseJsonString(raw, string.concat(prefix, ".symbol"));
            uint8 dec = uint8(vm.parseJsonUint(raw, string.concat(prefix, ".decimals")));
            address tokenAddr;
            if (hasExisting) {
                string memory tokenKey = string.concat(".tokens['", symbol, "']");
                if (vm.keyExistsJson(existingManifestJson, tokenKey)) {
                    tokenAddr = vm.parseJsonAddress(existingManifestJson, tokenKey);
                }
            }
            if (tokenAddr == address(0)) {
                vm.startBroadcast(ACCOUNT);
                TestToken deployed = new TestToken(symbol, dec);
                tokenAddr = address(deployed);
                registry.setAsset(tokenAddr, true);
                uint256 funding = 500_000 * (10 ** dec);
                require(deployed.transfer(PAYER, funding), "TestToken transfer failed");
                vm.stopBroadcast();
            }
            require(
                TestToken(tokenAddr).decimals() == dec
                    && keccak256(bytes(TestToken(tokenAddr).symbol())) == keccak256(bytes(symbol)),
                string.concat("Local token mismatch: ", vm.toString(catalogChainId), "-", symbol)
            );
            if (!firstToken) tokensJson = string.concat(tokensJson, ",");
            tokensJson = string.concat(tokensJson, '"', symbol, '":"', vm.toString(tokenAddr), '"');
            firstToken = false;
        }
        tokensJson = string.concat(tokensJson, "}");

        predicted = deployer.predict(bytes32(0));
        manifestJson = string.concat(
            '{"registry":"',
            vm.toString(address(registry)),
            '","deployer":"',
            vm.toString(address(deployer)),
            '","factory":"',
            vm.toString(address(factory)),
            '","executor":"',
            vm.toString(EXECUTOR),
            '","payer":"',
            vm.toString(PAYER),
            '","tokens":',
            tokensJson,
            ',"chain_id":',
            vm.toString(LOCAL_CHAIN_ID),
            "}"
        );
        console2.log(manifestJson);
    }
}
