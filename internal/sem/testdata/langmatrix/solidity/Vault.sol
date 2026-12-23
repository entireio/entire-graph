pragma solidity ^0.8.20;

import {Base, Sink as Destination} from "./Base.sol";
import * as Math from "./Numbers.sol";
import "./Check.sol";

contract Vault is Base {
    using Math.Numbers for uint;
    struct Entry { uint value; }
    enum Status { Ready, Closed }
    event Saved(uint value);
    error Empty();
    Destination public sink;

    modifier active() {
        if (address(sink) == address(0)) revert Empty();
        _;
    }

    function deposit(uint value) public override active {
        check(value);
        super.deposit(value);
        record(value.twice());
    }

    function record(uint value) internal {
        sink.save(value);
        emit Saved(value);
    }
}
