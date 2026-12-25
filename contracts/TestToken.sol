// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.28;

import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";

contract TestToken is ERC20 {
    uint8 private immutable precision;

    constructor(string memory ticker, uint8 decimals_) ERC20(string.concat("Local ", ticker), ticker) {
        require(block.chainid == 31337);
        precision = decimals_;
        _mint(msg.sender, 1_000_000 * 10 ** uint256(decimals_));
    }

    function decimals() public view override returns (uint8) {
        return precision;
    }
}

/// A transfer burns one unit so the requested amount differs from the amount received.
contract FeeTestToken is TestToken {
    constructor() TestToken("FEE", 6) {}

    function _update(address from, address to, uint256 value) internal override {
        if (from != address(0) && to != address(0) && value > 0) {
            super._update(from, address(0), 1);
            --value;
        }
        super._update(from, to, value);
    }
}
