// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Ed25519} from "../src/Ed25519.sol";
import {Escrow} from "../src/Escrow.sol";
import {Terms} from "../src/Terms.sol";
import {Swaps} from "./Swaps.sol";
import {Ledger, PoliteToken, Token, Usdt} from "./Tokens.sol";

/// Plays several swaps at once, in random order: with ETH and three tokens, right and wrong secrets, and issuers that
/// pause tokens and freeze accounts. It predicts from its own books whether each call must work, and compares.
contract Players is Swaps {
    struct Swap {
        Terms terms;
        Escrow escrow;
        uint256 a;
        uint256 b;
        uint256 openedAt;
        bool isReady;
        bool aIsPublic;
        bool bIsPublic;
        uint256 extra; // what others sent to the escrow
    }

    uint256 private constant MOST_SWAPS = 6;
    Swap[] private swaps;
    address[4] public assets;

    constructor() {
        assets = [ETH, address(new Token()), address(new Usdt()), address(new PoliteToken())];
    }

    // ------------------------------------------------------------------ What Forge calls at random

    function open(uint256 asset, uint96 amount, uint32 t1, uint32 t2) external {
        uint256 n = swaps.length;
        if (n == MOST_SWAPS) return;
        Terms memory terms = newTerms(assets[asset % 4], uint256(amount) + 1);
        if (isPaused(terms.asset)) return;
        (terms.t1, terms.t2) = (t1 % 3 days + 1, t1 % 3 days + 2 + t2 % 3 days);
        // Accounts of their own for every swap, so that every payment can be told apart
        terms.buyer = address(uint160(0xB0000 + n));
        terms.seller = address(uint160(0x50000 + n));
        uint256 a = uint256(keccak256(abi.encode("a", n))) % Ed25519.L;
        uint256 b = uint256(keccak256(abi.encode("b", n))) % Ed25519.L;
        (terms.buyerKey, terms.sellerKey) = (Ed25519.commitment(a), Ed25519.commitment(b));
        Escrow escrow = open(terms);
        swaps.push(Swap(terms, escrow, a, b, block.timestamp, false, false, false, 0));
    }

    function ready(uint256 i, bool asBuyer) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        bool expected = asBuyer && !isDecided(swap) && !swap.isReady && age(swap) < swap.terms.t1;
        vm.prank(asBuyer ? swap.terms.buyer : swap.terms.seller);
        expect(swap, abi.encodeCall(Escrow.ready, (swap.terms)), expected);
        if (expected) swap.isReady = true;
    }

    function claim(uint256 i, uint256 which) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        bool expected = which % 4 != 0 && !isDecided(swap) && isSellersTurn(swap);
        uint256 before = held(swap);
        expect(swap, abi.encodeCall(Escrow.claim, (swap.terms, pick(swap, swap.b, swap.a, which))), expected);
        if (expected) {
            swap.bIsPublic = true;
            require(held(swap) == (isBlocked(swap, swap.terms.seller) ? before : 0), "claim: paid or not");
        }
    }

    function refund(uint256 i, uint256 which) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        bool expected = which % 4 != 0 && !isDecided(swap) && !isSellersTurn(swap);
        uint256 before = held(swap);
        expect(swap, abi.encodeCall(Escrow.refund, (swap.terms, pick(swap, swap.a, swap.b, which))), expected);
        if (expected) {
            swap.aIsPublic = true;
            require(held(swap) == (isBlocked(swap, swap.terms.buyer) ? before : 0), "refund: paid or not");
        }
    }

    function payout(uint256 i) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        bool expected = isDecided(swap) && held(swap) != 0 && !isBlocked(swap, winner(swap));
        expect(swap, abi.encodeCall(Escrow.payout, (swap.terms)), expected);
        if (expected) require(held(swap) == 0, "payout: paid");
    }

    /// Somebody asks for the payment at another address: the winner in half of the cases.
    function payoutTo(uint256 i, uint256 who) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        address loser = swap.aIsPublic ? swap.terms.seller : swap.terms.buyer;
        address[4] memory senders = [winner(swap), winner(swap), loser, STRANGER];
        bool expected = who % 4 < 2 && isDecided(swap) && held(swap) != 0 && !isBlocked(swap, elsewhere(swap));
        vm.prank(senders[who % 4]);
        expect(swap, abi.encodeCall(Escrow.payoutTo, (swap.terms, elsewhere(swap))), expected);
        if (expected) require(held(swap) == 0, "payoutTo: paid");
    }

    /// Lets time pass: any time up to a day, or right to one second before, at or after a deadline.
    function wait_(uint256 i, uint256 kind, uint32 time) external {
        uint256 target = block.timestamp + time % 1 days;
        if (swaps.length != 0 && kind % 2 == 0) {
            Swap storage swap = swaps[i % swaps.length];
            uint256 deadline = swap.openedAt + (kind % 4 == 0 ? swap.terms.t1 : swap.terms.t2) + time % 3 - 1;
            if (deadline > block.timestamp) target = deadline;
        }
        vm.warp(target);
    }

    function pause(uint256 token, bool on) external {
        Ledger(assets[token % 3 + 1]).pause(on);
    }

    function freeze(uint256 i, uint256 who, bool on) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        if (swap.terms.asset == ETH) return;
        address[3] memory accounts = [swap.terms.buyer, swap.terms.seller, address(swap.escrow)];
        Ledger(swap.terms.asset).freeze(accounts[who % 3], on);
    }

    function donate(uint256 i, uint8 amount) external {
        if (swaps.length == 0) return;
        Swap storage swap = swaps[i % swaps.length];
        if (swap.terms.asset == ETH) return; // an open escrow takes no ETH
        Ledger(swap.terms.asset).mint(address(swap.escrow), amount);
        swap.extra += amount;
    }

    // ------------------------------------------------------------------ What must always hold

    function checkBooks() external view {
        for (uint256 i = 0; i < swaps.length; ++i) {
            Swap storage swap = swaps[i];
            uint256 toBuyer = balance(swap.terms.asset, swap.terms.buyer);
            uint256 toSeller = balance(swap.terms.asset, swap.terms.seller);
            uint256 toOther = balance(swap.terms.asset, elsewhere(swap));
            uint256 all = swap.terms.amount + swap.extra;
            vm.assertEq(held(swap) + toBuyer + toSeller + toOther, all, "money got lost or came from nowhere");
            require(!(swap.aIsPublic && swap.bIsPublic), "both sides took the payment");
            require(toBuyer == 0 || swap.aIsPublic, "the buyer got money without publishing a");
            require(toSeller == 0 || swap.bIsPublic, "the seller got money without publishing b");
            require(isDecided(swap) || held(swap) == all, "money left before a claim or refund");
            Escrow.State state = swap.aIsPublic
                ? Escrow.State.Refunded
                : swap.bIsPublic ? Escrow.State.Claimed : swap.isReady ? Escrow.State.Ready : Escrow.State.Open;
            expectState(swap.escrow, state);
            Escrow.Side side =
                isDecided(swap) ? Escrow.Side.Nobody : isSellersTurn(swap) ? Escrow.Side.Seller : Escrow.Side.Buyer;
            vm.assertEq(uint256(swap.escrow.turn(swap.terms)), uint256(side), "turn");
        }
        for (uint256 i = 0; i < assets.length; ++i) {
            vm.assertEq(balance(assets[i], address(factory)), 0, "in the factory");
        }
    }

    /// Whatever has happened, nothing is stuck: once the issuers have lifted their blocks, every payment can leave.
    function settleEverything() external {
        for (uint256 i = 1; i < assets.length; ++i) {
            Ledger(assets[i]).pause(false);
        }
        for (uint256 i = 0; i < swaps.length; ++i) {
            Swap storage swap = swaps[i];
            address[3] memory accounts = [swap.terms.buyer, swap.terms.seller, address(swap.escrow)];
            for (uint256 j = 0; j < 3 && swap.terms.asset != ETH; ++j) {
                Ledger(swap.terms.asset).freeze(accounts[j], false);
            }
            if (!isDecided(swap)) {
                if (isSellersTurn(swap)) vm.warp(swap.openedAt + swap.terms.t2);
                swap.escrow.refund(swap.terms, swap.a);
                swap.aIsPublic = true;
            } else if (held(swap) != 0) {
                swap.escrow.payout(swap.terms);
            }
            vm.assertEq(held(swap), 0, "left in the escrow");
            uint256 paid = balance(swap.terms.asset, winner(swap)) + balance(swap.terms.asset, elsewhere(swap));
            vm.assertEq(paid, swap.terms.amount + swap.extra, "all to one side");
        }
    }

    // ------------------------------------------------------------------ The books

    function expect(Swap storage swap, bytes memory data, bool expected) private {
        (bool success,) = address(swap.escrow).call(data);
        vm.assertEq(success, expected, "a call that must work or must fail");
    }

    /// The right secret in three of four cases, otherwise a wrong one
    function pick(Swap storage swap, uint256 right, uint256 other, uint256 which) private view returns (uint256) {
        if (which % 4 != 0) return right;
        uint256[4] memory wrong = [other, right + 1, right + Ed25519.L, swaps[0].b ^ uint256(swap.terms.dealId)];
        return wrong[which / 4 % 4];
    }

    function age(Swap storage swap) private view returns (uint256) {
        return block.timestamp - swap.openedAt;
    }

    function isDecided(Swap storage swap) private view returns (bool) {
        return swap.aIsPublic || swap.bIsPublic;
    }

    function isSellersTurn(Swap storage swap) private view returns (bool) {
        if (age(swap) >= swap.terms.t2) return false;
        return swap.isReady || age(swap) >= swap.terms.t1;
    }

    function winner(Swap storage swap) private view returns (address) {
        return swap.aIsPublic ? swap.terms.buyer : swap.terms.seller;
    }

    /// Another address of the winner. No issuer ever freezes it.
    function elsewhere(Swap storage swap) private view returns (address) {
        return address(uint160(swap.terms.buyer) + 0x20000);
    }

    function held(Swap storage swap) private view returns (uint256) {
        return balance(swap.terms.asset, address(swap.escrow));
    }

    function isPaused(address asset) private view returns (bool) {
        return asset != ETH && Ledger(asset).paused();
    }

    function isBlocked(Swap storage swap, address to) private view returns (bool) {
        if (swap.terms.asset == ETH) return false;
        Ledger token = Ledger(swap.terms.asset);
        return token.paused() || token.frozen(address(swap.escrow)) || token.frozen(to);
    }
}

contract InvariantTest {
    struct FuzzSelector {
        address addr;
        bytes4[] selectors;
    }

    Players private players = new Players();

    /// These two tell Forge what to call at random: nothing but the ten actions of the players.
    function targetContracts() external view returns (address[] memory targets) {
        targets = new address[](1);
        targets[0] = address(players);
    }

    function targetSelectors() external view returns (FuzzSelector[] memory targets) {
        bytes4[10] memory actions = [
            Players.open.selector,
            Players.ready.selector,
            Players.claim.selector,
            Players.refund.selector,
            Players.payout.selector,
            Players.payoutTo.selector,
            Players.wait_.selector,
            Players.pause.selector,
            Players.freeze.selector,
            Players.donate.selector
        ];
        targets = new FuzzSelector[](1);
        targets[0] = FuzzSelector(address(players), new bytes4[](actions.length));
        for (uint256 i = 0; i < actions.length; ++i) {
            targets[0].selectors[i] = actions[i];
        }
    }

    function invariant_every_payment_goes_to_the_side_that_published_its_secret() external view {
        players.checkBooks();
    }

    /// Forge calls this at the end of every random run.
    function afterInvariant() external {
        players.settleEverything();
    }
}
