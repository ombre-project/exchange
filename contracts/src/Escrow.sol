// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Asset} from "./Asset.sol";
import {Ed25519} from "./Ed25519.sol";
import {EscrowAddress, Terms} from "./Terms.sol";

/// Holds the payment of one swap. docs/protocol.md describes the swap.
///
/// The buyer has locked ETH or a token here, and the seller sends OMB to an address whose key has two halves, a and b.
/// Whoever takes the payment publishes a half: the seller's claim publishes b, and the buyer's refund publishes a.
/// Nobody can change these rules. The payment goes to the side that published its half, or to where that side sends it.
contract Escrow {
    enum State {
        None,
        Open,
        Ready,
        Claimed,
        Refunded
    }
    enum Side {
        Nobody,
        Buyer,
        Seller
    }

    address private immutable FACTORY = msg.sender;
    address private immutable IMPLEMENTATION = address(this);

    /// When the escrow opened. T1 and T2 count from here.
    uint64 public openedAt;
    State public state;

    /// The buyer has seen the OMB.
    event OmbArrived();
    /// The seller took the payment. With b, the buyer can now collect the OMB.
    event Claimed(uint256 b);
    /// The buyer took the payment back. With a, the seller can now take the OMB back.
    event Refunded(uint256 a);
    /// The payment has left the escrow. If this is missing after a claim or refund, call payout().
    event PaidOut(address indexed to, uint256 amount);

    error NotTheFactory();
    error WrongTerms();
    error NotTheBuyer();
    error NotNow();
    error WrongSecret();
    error NotPaid();
    error NotTheWinner();
    error BadRecipient();

    /// This runs once, when the factory is created. On a chain where the key check does not work, nobody could ever
    /// take a payment out again, so there must be no factory there.
    constructor() {
        assert(Ed25519.publicKey(1) == 0x5866666666666666666666666666666666666666666666666666666666666666);
    }

    /// The address of an escrow is made from its terms, so other terms do not fit.
    modifier boundTo(Terms calldata terms) {
        if (EscrowAddress.compute(FACTORY, IMPLEMENTATION, terms) != address(this)) revert WrongTerms();
        _;
    }

    /// The factory calls this once, together with the payment, in the transaction that creates the escrow.
    function start() external payable {
        if (msg.sender != FACTORY) revert NotTheFactory();
        if (state != State.None) revert NotNow();
        openedAt = uint64(block.timestamp);
        state = State.Open;
    }

    /// Who can take the payment now. It is never both.
    function turn(Terms calldata terms) external view boundTo(terms) returns (Side) {
        return _turn(terms);
    }

    /// The buyer confirms that the OMB has arrived, so the seller need not wait for T1.
    function ready(Terms calldata terms) external boundTo(terms) {
        if (msg.sender != terms.buyer) revert NotTheBuyer();
        if (state != State.Open || block.timestamp - openedAt >= terms.t1) revert NotNow();
        state = State.Ready;
        emit OmbArrived();
    }

    /// Pays the seller. Anybody may send this, but only the seller knows b.
    function claim(Terms calldata terms, uint256 b) external boundTo(terms) {
        if (_turn(terms) != Side.Seller) revert NotNow();
        if (Ed25519.commitment(b) != terms.sellerKey) revert WrongSecret();
        state = State.Claimed;
        emit Claimed(b);
        _pay(terms.asset, terms.seller);
    }

    /// Pays the buyer back. Anybody may send this, but only the buyer knows a.
    function refund(Terms calldata terms, uint256 a) external boundTo(terms) {
        if (_turn(terms) != Side.Buyer) revert NotNow();
        if (Ed25519.commitment(a) != terms.buyerKey) revert WrongSecret();
        state = State.Refunded;
        emit Refunded(a);
        _pay(terms.asset, terms.buyer);
    }

    /// Repeats a payment that failed, for example because the token was paused. Anybody may send this.
    function payout(Terms calldata terms) external boundTo(terms) {
        if (!_pay(terms.asset, _winner(terms))) revert NotPaid();
    }

    /// Sends a payment that failed to another address, because the winner's own account cannot receive it. Only the
    /// winner may do this.
    function payoutTo(Terms calldata terms, address recipient) external boundTo(terms) {
        if (msg.sender != _winner(terms)) revert NotTheWinner();
        if (recipient == address(0) || recipient == address(this)) revert BadRecipient();
        if (!_pay(terms.asset, recipient)) revert NotPaid();
    }

    /// The only place that decides who can act. It is the table in section 5 of docs/protocol.md.
    function _turn(Terms calldata terms) private view returns (Side) {
        if (state != State.Open && state != State.Ready) return Side.Nobody;
        uint256 age = block.timestamp - openedAt;
        if (age >= terms.t2) return Side.Buyer;
        if (age >= terms.t1 || state == State.Ready) return Side.Seller;
        return Side.Buyer;
    }

    /// Who took the payment: the seller with a claim, or the buyer with a refund.
    function _winner(Terms calldata terms) private view returns (address) {
        if (state == State.Claimed) return terms.seller;
        if (state == State.Refunded) return terms.buyer;
        revert NotNow();
    }

    /// Sends everything that is here. It does not revert if that fails: the secret is public by now, so the claim or
    /// refund must stand. payout() can repeat it.
    function _pay(address asset, address to) private returns (bool paid) {
        uint256 amount = Asset.balance(asset, address(this));
        paid = amount != 0 && Asset.transfer(asset, to, amount);
        if (paid) emit PaidOut(to, amount);
    }
}
