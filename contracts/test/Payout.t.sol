// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Asset} from "../src/Asset.sol";
import {Escrow} from "../src/Escrow.sol";
import {EscrowFactory} from "../src/EscrowFactory.sol";
import {Terms} from "../src/Terms.sol";
import {Swaps} from "./Swaps.sol";
import {
    Answer,
    BusyReceiver,
    GasBurner,
    HookToken,
    Hooked,
    Ledger,
    LongAnswer,
    PoliteToken,
    RebasingToken,
    RefusingReceiver,
    Token,
    Usdt
} from "./Tokens.sol";
import {Cheats} from "./Vm.sol";

/// A claim or refund publishes a secret. So it must stand even if the payment does not go through, and the payment must
/// still reach the right side later.
contract PayoutTest is Swaps {
    /// Claims while something blocks the payment, waits until long after T2, and then asks for the payment again.
    function claimWhileBlocked(Terms memory terms, function(address, bool) internal block_) private {
        Escrow escrow = openAndReady(terms);
        uint256 before = balance(terms.asset, seller);
        block_(address(escrow), true);
        vm.expectEmit(address(escrow));
        emit Escrow.Claimed(B);
        escrow.claim(terms, B);
        expectState(escrow, Escrow.State.Claimed);
        vm.assertEq(balance(terms.asset, seller), before, "not paid yet");
        vm.assertEq(balance(terms.asset, address(escrow)), terms.amount, "still in the escrow");

        vm.expectRevert(Escrow.NotPaid.selector);
        escrow.payout(terms);
        vm.warp(START + 365 days);
        vm.expectRevert(Escrow.NotNow.selector);
        escrow.refund(terms, A);

        block_(address(escrow), false);
        vm.expectEmit(address(escrow));
        emit Escrow.PaidOut(seller, terms.amount);
        vm.prank(STRANGER);
        escrow.payout(terms);
        vm.assertEq(balance(terms.asset, seller), before + terms.amount, "paid");
        vm.assertEq(balance(terms.asset, address(escrow)), 0, "left in the escrow");
        vm.expectRevert(Escrow.NotPaid.selector); // nothing is left
        escrow.payout(terms);
        vm.warp(START);
    }

    Ledger private token;

    function pauseToken(address, bool on) private {
        token.pause(on);
    }

    function freezeSeller(address, bool on) private {
        token.freeze(seller, on);
    }

    function freezeEscrow(address escrow, bool on) private {
        token.freeze(escrow, on);
    }

    function refuseEth(address, bool on) private {
        giveCode(SELLER_KEY, on ? address(new RefusingReceiver()) : address(0));
    }

    function burnGas(address, bool on) private {
        giveCode(SELLER_KEY, on ? address(new GasBurner()) : address(0));
    }

    /// Lets an ordinary account run the code of a contract (EIP-7702). The address 0 takes the code away again.
    function giveCode(uint256 key, address code) private {
        vm.signAndAttachDelegation(code, key);
        (bool success,) = STRANGER.call(""); // any transaction carries the authorization
        require(success && vm.addr(key).code.length == (code == address(0) ? 0 : 23), "delegation");
    }

    function test_a_claim_stands_while_a_token_is_paused_or_frozen() external {
        address[3] memory assets = [address(new Token()), address(new Usdt()), address(new PoliteToken())];
        for (uint256 i = 0; i < assets.length; ++i) {
            token = Ledger(assets[i]);
            claimWhileBlocked(newTerms(assets[i], 1000), pauseToken);
            claimWhileBlocked(newTerms(assets[i], 1000), freezeSeller);
            claimWhileBlocked(newTerms(assets[i], 1000), freezeEscrow);
        }
    }

    function test_a_claim_stands_while_the_seller_cannot_receive_eth() external {
        claimWhileBlocked(newTerms(ETH, 1000), refuseEth);
    }

    /// The seller's account uses up all the gas that it gets. An account gets 63 of 64 parts of the gas that is left,
    /// and the rest is enough to finish the claim.
    function test_a_claim_stands_when_the_seller_burns_all_gas() external {
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = openAndReady(terms);
        burnGas(address(0), true);
        escrow.claim{gas: 1_000_000}(terms, B);
        expectState(escrow, Escrow.State.Claimed);
        vm.assertEq(address(escrow).balance, 1000, "still in the escrow");
        vm.expectRevert(Escrow.NotPaid.selector);
        escrow.payout{gas: 1_000_000}(terms);
        burnGas(address(0), false);
        escrow.payout(terms);
        vm.assertEq(seller.balance, 1000, "paid");
    }

    /// The same for a refund, because a refund publishes a secret, too.
    function test_a_refund_stands_while_it_cannot_be_paid() external {
        token = new Usdt();
        Terms memory terms = newTerms(address(token), 1000);
        Escrow escrow = open(terms);
        token.freeze(buyer, true);
        escrow.refund(terms, A);
        expectState(escrow, Escrow.State.Refunded);
        vm.warp(START + T1);
        vm.expectRevert(Escrow.NotNow.selector);
        escrow.claim(terms, B);
        vm.expectRevert(Escrow.NotPaid.selector);
        escrow.payout(terms);
        token.freeze(buyer, false);
        escrow.payout(terms);
        vm.assertEq(token.balanceOf(buyer), 1000, "back to the buyer");
    }

    /// The winner's own account may never be able to receive the payment. Then the winner can name another address, and
    /// nobody else can.
    function test_only_the_winner_can_name_another_address() external {
        token = new Token();
        for (uint256 i = 0; i < 4; ++i) {
            Terms memory terms = newTerms(i < 2 ? ETH : address(token), 1000);
            bool isClaim = i % 2 == 0;
            (address winner, address loser) = isClaim ? (seller, buyer) : (buyer, seller);
            address other = address(uint160(0x07E2 + i));
            Escrow escrow = isClaim ? openAndReady(terms) : open(terms);
            address[5] memory all = [winner, loser, STRANGER, other, address(factory)];
            for (uint256 j = 0; j < all.length; ++j) {
                expectPayoutToFails(escrow, terms, all[j], other, Escrow.NotNow.selector); // nobody has won yet
            }
            if (i < 2) giveCode(isClaim ? SELLER_KEY : BUYER_KEY, address(new RefusingReceiver()));
            else token.freeze(winner, true);
            if (isClaim) escrow.claim(terms, B);
            else escrow.refund(terms, A);

            for (uint256 j = 1; j < all.length; ++j) {
                expectPayoutToFails(escrow, terms, all[j], other, Escrow.NotTheWinner.selector);
            }
            expectPayoutToFails(escrow, terms, winner, address(0), Escrow.BadRecipient.selector);
            expectPayoutToFails(escrow, terms, winner, address(escrow), Escrow.BadRecipient.selector);
            expectPayoutToFails(escrow, terms, winner, winner, Escrow.NotPaid.selector); // still blocked
            vm.assertEq(balance(terms.asset, address(escrow)), 1000, "still in the escrow");

            vm.expectEmit(address(escrow));
            emit Escrow.PaidOut(other, 1000);
            vm.prank(winner);
            escrow.payoutTo(terms, other);
            vm.assertEq(balance(terms.asset, other), 1000, "paid to the other address");
            vm.assertEq(balance(terms.asset, address(escrow)), 0, "left in the escrow");
            expectState(escrow, isClaim ? Escrow.State.Claimed : Escrow.State.Refunded);
            expectPayoutToFails(escrow, terms, winner, other, Escrow.NotPaid.selector); // nothing is left
        }
    }

    function expectPayoutToFails(Escrow escrow, Terms memory terms, address sender, address to, bytes4 reason) private {
        vm.expectRevert(reason);
        vm.prank(sender);
        escrow.payoutTo(terms, to);
    }

    /// Accounts with code of their own, as contracts or through EIP-7702, get their ETH at once. transfer() and send()
    /// give 2300 gas, which is far too little for the first one. The second one gives a very long answer, and with its
    /// gas limit the claim would fail if it copied the answer.
    function test_accounts_with_code_receive_eth() external {
        address[2] memory receivers = [address(new BusyReceiver()), address(new LongAnswer())];
        uint256[2] memory gasLimits = [uint256(2_000_000), 500_000];
        for (uint256 i = 0; i < receivers.length; ++i) {
            for (uint256 j = 0; j < 2; ++j) {
                Terms memory terms = newTerms(ETH, 1000);
                if (j == 0) terms.seller = receivers[i];
                else giveCode(SELLER_KEY, receivers[i]);
                Escrow escrow = openAndReady(terms);
                uint256 before = terms.seller.balance;
                escrow.claim{gas: gasLimits[i]}(terms, B);
                vm.assertEq(terms.seller.balance, before + 1000, "paid");
                if (i == 0) vm.assertEq(BusyReceiver(payable(terms.seller)).count(), 1, "its code ran");
            }
        }
    }

    /// Whatever gas limit a claim has, it either changes nothing at all, or it stands and the money is safe. In between
    /// are limits with which the claim stands and its payment fails. A wallet's gas estimate finds one of those.
    function test_no_gas_limit_can_separate_a_claim_from_its_payment() external {
        address[3] memory assets = [ETH, address(new Token()), address(new Usdt())];
        address busy = address(new BusyReceiver());
        for (uint256 i = 0; i < assets.length; ++i) {
            uint256[3] memory outcomes;
            Terms memory terms = newTerms(assets[i], 1000);
            terms.seller = busy;
            Escrow escrow = openAndReady(terms);
            uint256 start = vm.snapshotState();
            for (uint256 gasLimit = 100_000; gasLimit < 1_500_000; gasLimit += gasLimit / 100) {
                (bool success,) = address(escrow).call{gas: gasLimit}(abi.encodeCall(escrow.claim, (terms, B)));
                uint256 held = balance(assets[i], address(escrow));
                vm.assertEq(held + balance(assets[i], busy), 1000, "all the money");
                if (!success) {
                    expectState(escrow, Escrow.State.Ready);
                    vm.assertEq(held, 1000, "nothing happened");
                    ++outcomes[0];
                } else {
                    expectState(escrow, Escrow.State.Claimed);
                    ++outcomes[held == 0 ? 2 : 1];
                    if (held != 0) escrow.payout(terms);
                    vm.assertEq(balance(assets[i], busy), 1000, "paid in the end");
                }
                vm.revertToState(start);
            }
            require(outcomes[0] > 0 && outcomes[1] > 0 && outcomes[2] > 0, "all three outcomes came up");
        }
    }

    /// An issuer that freezes one escrow stops one swap. All others go on, and new ones can open.
    function test_a_frozen_escrow_does_not_stop_other_swaps() external {
        Token usdc = new Token();
        Terms memory first = newTerms(address(usdc), 1000);
        Terms memory second = newTerms(address(usdc), 300);
        Escrow frozen = openAndReady(first);
        Escrow free = openAndReady(second);
        usdc.freeze(address(frozen), true);
        frozen.claim(first, B);
        free.claim(second, B);
        vm.assertEq(usdc.balanceOf(seller), 300, "paid by the free one");
        openAndReady(newTerms(address(usdc), 50));
    }

    /// If the issuer freezes the factory, no new swap can open, but the open ones do not need the factory.
    function test_open_swaps_do_not_need_the_factory() external {
        Token usdc = new Token();
        Terms memory terms = newTerms(address(usdc), 1000);
        Escrow escrow = openAndReady(terms);
        usdc.freeze(address(factory), true);
        escrow.claim(terms, B);
        vm.assertEq(usdc.balanceOf(seller), 1000, "paid");
    }

    /// The winner gets everything that is in the escrow, so a fee or a rebase that comes later cannot lock it.
    function test_a_token_that_changes_later_locks_nothing() external {
        Usdt usdt = new Usdt();
        Terms memory terms = newTerms(address(usdt), 1_000_000);
        Escrow escrow = openAndReady(terms);
        usdt.setFee(100);
        escrow.claim(terms, B);
        vm.assertEq(usdt.balanceOf(seller), 990_000, "less the fee of 1%");
        vm.assertEq(usdt.balanceOf(address(escrow)), 0, "left in the escrow");

        RebasingToken rebasing = new RebasingToken();
        uint256[2] memory percents = [uint256(50), 200];
        for (uint256 i = 0; i < 2; ++i) {
            rebasing.rebase(100);
            uint256 before = rebasing.balanceOf(seller);
            terms = newTerms(address(rebasing), 1000);
            escrow = openAndReady(terms);
            rebasing.rebase(percents[i]);
            escrow.claim(terms, B);
            vm.assertEq(rebasing.balanceOf(address(escrow)), 0, "left in the escrow");
            vm.assertEq(rebasing.balanceOf(seller), (before + 1000) * percents[i] / 100, "all of it");
        }
    }

    /// Tokens that somebody sends to an escrow after the end go to the winner, too.
    function test_late_money_goes_to_the_winner() external {
        Token usdc = new Token();
        Terms memory terms = newTerms(address(usdc), 1000);
        Escrow escrow = openAndReady(terms);
        escrow.claim(terms, B);
        usdc.mint(address(escrow), 5);
        escrow.payout(terms);
        vm.assertEq(usdc.balanceOf(seller), 1005, "all to the seller");
    }

    function test_no_payout_before_a_claim_or_refund() external {
        Terms memory terms = newTerms(ETH, 1000);
        address escrow = factory.escrowOf(terms);
        Escrow opened = open(terms);
        uint256[4] memory ages = [uint256(0), T1, T2, 365 days];
        for (uint256 i = 0; i < ages.length; ++i) {
            vm.warp(START + ages[i]);
            vm.expectRevert(Escrow.NotNow.selector);
            opened.payout(terms);
        }
        vm.assertEq(escrow.balance, 1000, "still there");
    }
}

/// Tries everything again from inside a payment. It knows both secrets, which nobody does in a real swap.
contract Reenterer is Hooked {
    EscrowFactory private immutable FACTORY;
    uint256 private immutable A_;
    uint256 private immutable B_;
    Terms private terms;
    Terms private second;
    uint256 public calls;
    uint256 public successes;

    constructor(EscrowFactory factory, uint256 a, uint256 b) payable {
        (FACTORY, A_, B_) = (factory, a, b);
    }

    function aim(Terms calldata terms_) external {
        terms = terms_;
    }

    /// Opens another escrow from inside the opening of the first one.
    function alsoOpen(Terms calldata second_) external {
        second = second_;
    }

    function run(address target, uint256 value, bytes calldata data) external returns (bool success) {
        (success,) = target.call{value: value}(data);
    }

    receive() external payable {
        _attack();
    }

    function onTokens() external {
        _attack();
    }

    function _attack() private {
        ++calls;
        if (calls > 3) return;
        Escrow escrow = Escrow(FACTORY.escrowOf(terms));
        _try(address(escrow), abi.encodeCall(escrow.claim, (terms, B_)));
        _try(address(escrow), abi.encodeCall(escrow.refund, (terms, A_)));
        _try(address(escrow), abi.encodeCall(escrow.payout, (terms)));
        _try(address(escrow), abi.encodeCall(escrow.payoutTo, (terms, address(this))));
        _try(address(escrow), abi.encodeCall(escrow.ready, (terms)));
        _try(address(escrow), abi.encodeCall(escrow.start, ()));
        _try(address(FACTORY), abi.encodeCall(FACTORY.open, (terms, 0, type(uint256).max)));
        if (second.amount != 0) {
            Terms memory next = second;
            delete second;
            FACTORY.open(next, 0, type(uint256).max);
        }
    }

    function _try(address target, bytes memory data) private {
        (bool success,) = target.call(data);
        if (success) ++successes;
    }
}

contract ReentrancyTest is Swaps {
    Reenterer private attacker = new Reenterer(factory, A, B);

    function expectNoSuccess() private view {
        require(attacker.calls() > 0, "it was not called");
        vm.assertEq(attacker.successes(), 0, "successful calls");
    }

    function test_a_seller_is_paid_once() external {
        address[2] memory assets = [ETH, address(new HookToken())];
        for (uint256 i = 0; i < assets.length; ++i) {
            open(newTerms(assets[i], 5000)); // the money of others, which must stay where it is
            Terms memory terms = newTerms(assets[i], 1000);
            terms.seller = address(attacker);
            attacker.aim(terms);
            Escrow escrow = openAndReady(terms);
            escrow.claim(terms, B);
            expectNoSuccess();
            expectState(escrow, Escrow.State.Claimed);
            vm.assertEq(balance(assets[i], address(attacker)), 1000, "paid once");
            vm.assertEq(balance(assets[i], address(escrow)), 0, "left in the escrow");
        }
    }

    function test_a_buyer_is_refunded_once() external {
        address[2] memory assets = [ETH, address(new HookToken())];
        for (uint256 i = 0; i < assets.length; ++i) {
            open(newTerms(assets[i], 5000));
            Terms memory terms = newTerms(assets[i], 1000);
            terms.buyer = address(attacker);
            attacker.aim(terms);
            Escrow escrow = open(terms);
            escrow.refund(terms, A);
            expectNoSuccess();
            expectState(escrow, Escrow.State.Refunded);
            vm.assertEq(balance(assets[i], address(attacker)), 1000, "refunded once");
            vm.assertEq(balance(assets[i], address(escrow)), 0, "left in the escrow");
        }
    }

    /// The same for an address that the winner has named.
    function test_a_named_address_is_paid_once() external {
        HookToken token = new HookToken();
        open(newTerms(address(token), 5000));
        Terms memory terms = newTerms(address(token), 1000);
        attacker.aim(terms);
        Escrow escrow = openAndReady(terms);
        token.freeze(seller, true);
        escrow.claim(terms, B);
        vm.prank(seller);
        escrow.payoutTo(terms, address(attacker));
        expectNoSuccess();
        vm.assertEq(token.balanceOf(address(attacker)), 1000, "paid once");
        vm.assertEq(token.balanceOf(address(escrow)), 0, "left in the escrow");
    }

    /// While the payment is on its way into a new escrow, nothing works there yet. Another escrow can open at that
    /// moment, and both hold their own payment.
    function test_a_token_that_calls_the_buyer_during_the_opening() external {
        HookToken token = new HookToken();
        Terms memory terms = newTerms(address(token), 1000);
        (terms.t1, terms.t2) = (type(uint32).max - 1, type(uint32).max); // the escrow has no opening time yet
        Terms memory second = newTerms(address(token), 70);
        (terms.buyer, second.buyer) = (address(attacker), address(attacker));
        token.mint(address(attacker), 1070);
        approve(address(token), address(attacker), 1070);
        attacker.aim(terms);
        attacker.alsoOpen(second);
        Escrow escrow = openAs(address(attacker), terms);
        expectNoSuccess();
        expectState(escrow, Escrow.State.Open);
        vm.assertEq(token.balanceOf(address(escrow)), 1000, "in the first escrow");
        vm.assertEq(token.balanceOf(factory.escrowOf(second)), 70, "in the second escrow");
        expectState(Escrow(factory.escrowOf(second)), Escrow.State.Open);
    }
}

contract AnswerTest is Cheats {
    /// A balance counts only if the call worked and gave at least 32 bytes.
    function test_strange_answers_about_a_balance() external {
        vm.assertEq(balance(false, abi.encode(7)), 7, "a normal answer");
        vm.assertEq(balance(false, abi.encode(7, 8)), 7, "a longer answer");
        vm.assertEq(balance(false, ""), 0, "no answer");
        vm.assertEq(balance(false, hex"07"), 0, "a single byte");
        vm.assertEq(balance(true, abi.encode(7)), 0, "a failure with 32 bytes");
        vm.assertEq(balance(true, hex"07"), 0, "a failure with a single byte");
        vm.assertEq(balance(true, ""), 0, "a failure without an answer");
    }

    /// Tokens have moved only if the call worked and the answer is true or nothing at all.
    function test_strange_answers_about_a_transfer() external {
        vm.assertEq(moves(false, abi.encode(1)), true, "true");
        vm.assertEq(moves(false, ""), true, "no answer");
        vm.assertEq(moves(false, abi.encode(0)), false, "false");
        vm.assertEq(moves(false, abi.encode(2)), false, "neither true nor false");
        vm.assertEq(moves(false, hex"01"), false, "a single byte");
        vm.assertEq(moves(true, abi.encode(1)), false, "a failure that says true");
        vm.assertEq(moves(true, ""), false, "a failure without an answer");
    }

    function balance(bool fails, bytes memory answer) private returns (uint256) {
        return Asset.balance(address(new Answer(fails, answer)), address(this));
    }

    function moves(bool fails, bytes memory answer) private returns (bool success) {
        address token = address(new Answer(fails, answer));
        success = Asset.transfer(token, address(1), 7);
        vm.assertEq(Asset.transferFrom(token, address(this), address(1), 7), success, "transferFrom");
    }
}
