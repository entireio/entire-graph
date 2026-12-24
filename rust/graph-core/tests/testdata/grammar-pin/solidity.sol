// SPDX-License-Identifier: MIT
// Valid Solidity constructs that the pinned grammar must keep.
// pin: contract Vault
// pin: error Vault.Empty
// pin: event Vault.Deposited
// pin: field Vault.balances
// pin: interface IVault
// pin: library Math
// pin: method IVault.deposit
// pin: method Math.add
// pin: method Vault.deposit
// pin: modifier Vault.nonZero
pragma solidity ^0.8.20;

interface IVault {
    function deposit() external payable;
}

contract Vault is IVault {
    mapping(address => uint256) public balances;
    event Deposited(address indexed who, uint256 amount);
    error Empty();

    modifier nonZero() {
        if (msg.value == 0) revert Empty();
        _;
    }

    function deposit() external payable nonZero {
        balances[msg.sender] += msg.value;
        emit Deposited(msg.sender, msg.value);
    }
}

library Math {
    function add(uint256 a, uint256 b) internal pure returns (uint256) {
        return a + b;
    }
}
