// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {WalletRegistry} from "../../src/RillPay.sol";

contract TestRegistryV2 is WalletRegistry {
    uint256 public revision;

    function initializeV2() external reinitializer(2) onlyOwner {
        revision = 2;
    }
}
