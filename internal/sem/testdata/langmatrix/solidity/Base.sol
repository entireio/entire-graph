pragma solidity ^0.8.20;

abstract contract Base {
    function deposit(uint value) public virtual {}
}

interface Sink {
    function save(uint value) external;
}
