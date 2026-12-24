// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Asset} from "./Asset.sol";
import {Escrow} from "./Escrow.sol";
import {EscrowAddress, Terms} from "./Terms.sol";

/// Opens one escrow for each swap and takes the buyer's payment into it.
///
/// It has no owner and no settings, it keeps nothing, and it has no power over an escrow that is open. It works the
/// same on every EVM chain: the token, the amount and the time limits come with the terms of each swap.
contract EscrowFactory {
    /// The code that all escrows run.
    address public immutable IMPLEMENTATION = address(new Escrow());

    event Opened(bytes32 indexed dealId, address indexed buyer, address indexed seller, address escrow, Terms terms);

    error NotTheBuyer();
    error NotInTime();
    error BadTerms();
    error AlreadyOpened();
    error WrongPayment();

    /// The address of the escrow with these terms, whether it is open yet or not.
    function escrowOf(Terms calldata terms) public view returns (address) {
        return EscrowAddress.compute(address(this), IMPLEMENTATION, terms);
    }

    /// Opens the escrow and pays into it. The buyer sends ETH along, or has approved the token for this contract.
    ///
    /// The call works only from `minOpenTime` to `maxOpenTime`. T1 and T2 count from the time of the block, and a chain
    /// may allow blocks to be dated hours behind the real time. Without this limit, T1 could be almost over at the
    /// start.
    function open(Terms calldata terms, uint256 minOpenTime, uint256 maxOpenTime)
        external
        payable
        returns (address escrow)
    {
        if (msg.sender != terms.buyer) revert NotTheBuyer();
        if (block.timestamp < minOpenTime || block.timestamp > maxOpenTime) revert NotInTime();
        if (
            terms.seller == address(0) || terms.amount == 0 || terms.buyerKey == 0 || terms.sellerKey == 0
                || terms.buyerKey == terms.sellerKey || terms.t1 == 0 || terms.t2 <= terms.t1 || terms.dealId == 0
        ) revert BadTerms();
        if (msg.value != (terms.asset == address(0) ? terms.amount : 0)) revert WrongPayment();
        escrow = escrowOf(terms);
        if (escrow.code.length != 0) revert AlreadyOpened();

        bytes memory code = EscrowAddress.creationCode(IMPLEMENTATION);
        bytes32 salt = EscrowAddress.salt(terms);
        address created;
        assembly ("memory-safe") {
            created := create2(0, add(code, 32), mload(code), salt)
        }
        assert(created == escrow);

        if (terms.asset != address(0)) {
            uint256 before = Asset.balance(terms.asset, escrow);
            bool done = Asset.transferFrom(terms.asset, msg.sender, escrow, terms.amount);
            // The escrow must get the exact amount. A token that takes a fee does not pass.
            if (!done || Asset.balance(terms.asset, escrow) != before + terms.amount) revert WrongPayment();
        }
        Escrow(escrow).start{value: msg.value}();
        emit Opened(terms.dealId, terms.buyer, terms.seller, escrow, terms);
    }
}
