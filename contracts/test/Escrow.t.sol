// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Ed25519} from "../src/Ed25519.sol";
import {Escrow} from "../src/Escrow.sol";
import {EscrowFactory} from "../src/EscrowFactory.sol";
import {EscrowAddress, Terms} from "../src/Terms.sol";
import {Swaps} from "./Swaps.sol";
import {Textbook} from "./Textbook.sol";
import {
    BonusOnTransfer,
    FeeOnTransfer,
    LyingToken,
    PoliteToken,
    RebasingToken,
    RestlessToken,
    Token,
    Usdt
} from "./Tokens.sol";
import {Vectors} from "./Vectors.sol";

contract OpeningTest is Swaps {
    /// The compiler makes the same code on every computer. Whoever creates or checks a factory can compare this hash.
    function test_the_compiled_code_is_the_expected_one() external pure {
        bytes32 expected = 0x74c44644edbd18494fac866f697549f31fe870b5962446242f5e5fbb1018b5dd;
        vm.assertEq(keccak256(type(EscrowFactory).creationCode), expected, "code of the factory");
    }

    /// A factory cannot be created where the precompiled contract at address 5 is missing (no answer), fails, or
    /// computes something else.
    function test_no_factory_where_the_key_check_does_not_work() external {
        for (uint256 i = 0; i < 12; ++i) {
            if (i == 0) vm.mockCallRevert(address(5), "", "");
            else vm.mockCall(address(5), "", i == 1 ? bytes("") : abi.encode(i));
            (bool success,) = address(this).call(abi.encodeCall(this.createFactory, ()));
            require(!success, "a factory without a working key check");
        }
        vm.clearMockedCalls();
        this.createFactory();
    }

    function createFactory() external {
        new EscrowFactory();
    }

    function test_opens_with_eth_and_with_every_kind_of_token() external {
        address[4] memory assets = [ETH, address(new Token()), address(new Usdt()), address(new PoliteToken())];
        for (uint256 i = 0; i < assets.length; ++i) {
            Terms memory terms = newTerms(assets[i], 1000);
            address expected = factory.escrowOf(terms);
            vm.assertEq(expected.code.length, 0, "no code before");
            fund(terms);

            vm.expectEmit(address(factory));
            emit EscrowFactory.Opened(terms.dealId, buyer, seller, expected, terms);
            Escrow escrow = openAs(buyer, terms);

            vm.assertEq(address(escrow), expected, "address");
            vm.assertEq(expected.code.length, 45, "a minimal proxy");
            expectState(escrow, Escrow.State.Open);
            vm.assertEq(escrow.openedAt(), START, "openedAt");
            vm.assertEq(uint256(escrow.turn(terms)), uint256(Escrow.Side.Buyer), "turn");
            vm.assertEq(balance(assets[i], expected), 1000, "in the escrow");
            vm.assertEq(balance(assets[i], buyer), 0, "left to the buyer");
            vm.assertEq(balance(assets[i], address(factory)), 0, "in the factory");
        }
    }

    function test_only_the_buyer_can_open() external {
        Token token = new Token();
        Terms memory terms = newTerms(address(token), 1000);
        fund(terms);
        // The buyer has approved the factory. Nobody else may use that.
        address[3] memory others = [seller, STRANGER, address(factory)];
        for (uint256 i = 0; i < others.length; ++i) {
            vm.expectRevert(EscrowFactory.NotTheBuyer.selector);
            openAs(others[i], terms);
        }
        openAs(buyer, terms);
    }

    function test_opens_only_between_minOpenTime_and_maxOpenTime() external {
        uint256 min = START + 100;
        uint256 max = START + 200;
        uint256[6] memory times = [min - 1, min, min + 1, max - 1, max, max + 1];
        for (uint256 i = 0; i < times.length; ++i) {
            Terms memory terms = newTerms(ETH, 1000);
            fund(terms);
            vm.warp(times[i]);
            bool tooEarlyOrTooLate = i == 0 || i == 5;
            if (tooEarlyOrTooLate) vm.expectRevert(EscrowFactory.NotInTime.selector);
            vm.prank(buyer);
            factory.open{value: 1000}(terms, min, max);
            vm.assertEq(factory.escrowOf(terms).code.length, tooEarlyOrTooLate ? 0 : 45, "code");
        }
        // If the end is before the start, there is no right time, not even between the two.
        Terms memory never = newTerms(ETH, 1000);
        fund(never);
        vm.warp(START + 150);
        vm.expectRevert(EscrowFactory.NotInTime.selector);
        vm.prank(buyer);
        factory.open{value: 1000}(never, max, min);
    }

    function test_the_same_terms_open_only_once() external {
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = open(terms);
        fund(terms);
        vm.expectRevert(EscrowFactory.AlreadyOpened.selector);
        openAs(buyer, terms);
        escrow.refund(terms, A);
        vm.expectRevert(EscrowFactory.AlreadyOpened.selector);
        openAs(buyer, terms);
    }

    function test_senseless_terms_are_refused() external {
        for (uint256 i = 0; i < 10; ++i) {
            Terms memory terms = newTerms(ETH, 1000);
            if (i == 0) terms.seller = address(0);
            if (i == 1) terms.amount = 0;
            if (i == 2) terms.buyerKey = 0;
            if (i == 3) terms.sellerKey = 0;
            if (i == 4) terms.sellerKey = terms.buyerKey;
            if (i == 5) terms.t1 = 0;
            if (i == 6) terms.t2 = terms.t1;
            if (i == 7) terms.t2 = terms.t1 - 1;
            if (i == 8) (terms.t1, terms.t2) = (0, 0);
            if (i == 9) terms.dealId = 0;
            fund(terms);
            vm.expectRevert(EscrowFactory.BadTerms.selector);
            openAs(buyer, terms);
        }
        // The smallest and the largest terms that make sense
        Terms memory smallest = newTerms(ETH, 1);
        (smallest.t1, smallest.t2) = (1, 2);
        open(smallest);
        Terms memory largest = newTerms(address(new Token()), type(uint256).max);
        (largest.t1, largest.t2) = (type(uint32).max - 1, type(uint32).max);
        open(largest);
    }

    function test_the_exact_eth_is_required() external {
        Terms memory terms = newTerms(ETH, 1000);
        vm.deal(buyer, 5000);
        uint256[4] memory wrong = [uint256(0), 999, 1001, 2000];
        for (uint256 i = 0; i < wrong.length; ++i) {
            vm.expectRevert(EscrowFactory.WrongPayment.selector);
            vm.prank(buyer);
            factory.open{value: wrong[i]}(terms, START, START);
        }
        Terms memory withToken = newTerms(address(new Token()), 1000);
        fund(withToken);
        vm.expectRevert(EscrowFactory.WrongPayment.selector);
        vm.prank(buyer);
        factory.open{value: 1}(withToken, START, START);
    }

    function test_only_the_exact_amount_of_a_token_is_accepted() external {
        Usdt withFee = new Usdt();
        withFee.setFee(1);
        RebasingToken rounds = new RebasingToken();
        rounds.rebase(103);
        address[8] memory assets = [
            address(withFee), // takes 0.01% of 1,000,000
            address(new LyingToken()),
            address(rounds), // 1,000,000 become 999,999
            address(new FeeOnTransfer()),
            address(new BonusOnTransfer()),
            address(new RestlessToken()),
            address(0xC0DE1E55), // no contract
            address(factory) // a contract, but no token
        ];
        for (uint256 i = 0; i < assets.length; ++i) {
            Terms memory terms = newTerms(assets[i], 1_000_000);
            if (i < 6) fund(terms);
            vm.expectRevert(EscrowFactory.WrongPayment.selector);
            openAs(buyer, terms);
            vm.assertEq(factory.escrowOf(terms).code.length, 0, "no escrow is left behind");
        }
    }

    function test_an_approval_and_the_money_are_required() external {
        address[3] memory assets = [address(new Token()), address(new Usdt()), address(new PoliteToken())];
        for (uint256 i = 0; i < assets.length; ++i) {
            Terms memory terms = newTerms(assets[i], 1000);
            approve(assets[i], buyer, 1000);
            vm.expectRevert(EscrowFactory.WrongPayment.selector); // no money
            openAs(buyer, terms);
            Token(assets[i]).mint(buyer, 1000);
            approve(assets[i], buyer, 0);
            approve(assets[i], buyer, 999);
            vm.expectRevert(EscrowFactory.WrongPayment.selector); // too small an approval
            openAs(buyer, terms);
            approve(assets[i], buyer, 0);
            approve(assets[i], buyer, 1000);
            openAs(buyer, terms);
        }
    }

    /// USDT on Ethereum changes an approval only from or to 0. So a leftover approval must be reset first.
    function test_a_leftover_usdt_approval_must_be_reset() external {
        Usdt usdt = new Usdt();
        Terms memory terms = newTerms(address(usdt), 1000);
        usdt.mint(buyer, 1000);
        approve(address(usdt), buyer, 7);
        vm.expectRevert(bytes("set it to 0 first"));
        vm.prank(buyer);
        usdt.approve(address(factory), 1000);
        approve(address(usdt), buyer, 0);
        approve(address(usdt), buyer, 1000);
        openAs(buyer, terms);
        // An opening uses up the approval, so the next one needs no reset.
        vm.assertEq(usdt.allowance(buyer, address(factory)), 0, "approval left");
        open(newTerms(address(usdt), 500));
    }

    /// Anybody can send something to the address of an escrow before it opens. It does no harm, and the winner gets it.
    function test_money_that_was_there_before_does_no_harm() external {
        address[2] memory assets = [ETH, address(new Token())];
        for (uint256 i = 0; i < assets.length; ++i) {
            Terms memory terms = newTerms(assets[i], 1000);
            address early = factory.escrowOf(terms);
            if (assets[i] == ETH) vm.deal(early, 1000);
            else Token(assets[i]).mint(early, 1000);
            Escrow escrow = open(terms);
            escrow.refund(terms, A);
            vm.assertEq(balance(assets[i], buyer), 2000, "back to the buyer");
        }
    }

    function test_every_term_changes_the_address() external {
        Terms memory terms = newTerms(ETH, 1000);
        address[10] memory addresses;
        addresses[9] = factory.escrowOf(terms);
        for (uint256 i = 0; i < 9; ++i) {
            addresses[i] = factory.escrowOf(changed(terms, i));
        }
        for (uint256 i = 0; i < 10; ++i) {
            for (uint256 j = 0; j < i; ++j) {
                require(addresses[i] != addresses[j], "the same address");
            }
        }
    }

    function test_fuzz_opens(uint256 amount, uint32 t1, uint32 t2, bool withToken) external {
        t1 = uint32(t1 % (type(uint32).max - 1) + 1);
        t2 = uint32(uint256(t2) % (type(uint32).max - t1) + t1 + 1);
        amount = withToken ? amount % type(uint256).max + 1 : amount % 1e30 + 1;
        Terms memory terms = newTerms(withToken ? address(new Token()) : ETH, amount);
        (terms.t1, terms.t2) = (t1, t2);
        Escrow escrow = open(terms);
        vm.assertEq(balance(terms.asset, address(escrow)), amount, "in the escrow");
        escrow.refund(terms, A);
        vm.assertEq(balance(terms.asset, buyer), amount, "back to the buyer");
    }
}

/// The program computes the address of an escrow, and whose turn it is, without asking the contract. So both must
/// always agree. tests/vectors.txt has examples that Python computed.
contract AgreementTest is Swaps, Vectors {
    function compute(address anyFactory, address implementation, Terms calldata terms) external pure returns (address) {
        return EscrowAddress.compute(anyFactory, implementation, terms);
    }

    function toAddress(string memory text) private pure returns (address) {
        return address(bytes20(vm.parseBytes(text)));
    }

    function test_addresses_are_the_expected_ones() external view {
        string[][] memory lines = vectors("escrow", 5);
        for (uint256 i = 0; i < lines.length; ++i) {
            string[] memory line = lines[i];
            Terms memory terms = abi.decode(vm.parseBytes(line[5]), (Terms));
            vm.assertEq(terms.buyerKey, Ed25519.commitment(uint256(vm.parseBytes32(line[2]))), "buyerKey");
            vm.assertEq(terms.sellerKey, Ed25519.commitment(uint256(vm.parseBytes32(line[3]))), "sellerKey");
            address implementation = toAddress(line[6]);
            vm.assertEq(implementation, vm.computeCreateAddress(toAddress(line[4]), 1), "IMPLEMENTATION");
            vm.assertEq(this.compute(toAddress(line[4]), implementation, terms), toAddress(line[7]), line[1]);
        }
        vm.assertEq(factory.IMPLEMENTATION(), vm.computeCreateAddress(address(factory), 1), "of a real factory");
    }

    function test_turns_are_the_expected_ones() external {
        string[][] memory lines = vectors("turn", 84);
        for (uint256 i = 0; i < lines.length; ++i) {
            string[] memory line = lines[i];
            bytes32 state = keccak256(bytes(line[1]));
            vm.warp(START);
            Terms memory terms = newTerms(ETH, 1000);
            (terms.t1, terms.t2) = (uint32(vm.parseUint(line[3])), uint32(vm.parseUint(line[4])));
            Escrow escrow;
            if (state == keccak256("open") || state == keccak256("refunded")) {
                escrow = open(terms);
                if (state == keccak256("refunded")) escrow.refund(terms, A);
            } else {
                escrow = openAndReady(terms);
                if (state == keccak256("claimed")) escrow.claim(terms, B);
            }
            vm.warp(START + vm.parseUint(line[2]));
            bytes32 side = keccak256(bytes(line[5]));
            Escrow.Side expected = Escrow.Side.Nobody;
            if (side == keccak256("buyer")) expected = Escrow.Side.Buyer;
            if (side == keccak256("seller")) expected = Escrow.Side.Seller;
            vm.assertEq(uint256(escrow.turn(terms)), uint256(expected), vm.toString(i));
        }
    }
}

contract TimeTest is Swaps {
    struct Moment {
        uint256 age; // seconds after the opening
        bool isReady; // whether the buyer has called ready() before
        bool canClaim;
        bool canRefund;
        bool canReady;
    }

    /// Every second at which something changes, with the second before and after it. This is the table in section 5 of
    /// docs/protocol.md, written out by hand.
    function test_who_can_do_what_and_when() external {
        Moment[] memory moments = new Moment[](20);
        moments[0] = Moment(0, false, false, true, true);
        moments[1] = Moment(1, false, false, true, true);
        moments[2] = Moment(T1 - 1, false, false, true, true);
        moments[3] = Moment(T1, false, true, false, false);
        moments[4] = Moment(T1 + 1, false, true, false, false);
        moments[5] = Moment(T2 - 1, false, true, false, false);
        moments[6] = Moment(T2, false, false, true, false);
        moments[7] = Moment(T2 + 1, false, false, true, false);
        moments[8] = Moment(uint256(T2) + 3650 days, false, false, true, false);
        moments[9] = Moment(type(uint64).max - START, false, false, true, false);
        moments[10] = Moment(0, true, true, false, false);
        moments[11] = Moment(1, true, true, false, false);
        moments[12] = Moment(T1 - 1, true, true, false, false);
        moments[13] = Moment(T1, true, true, false, false);
        moments[14] = Moment(T1 + 1, true, true, false, false);
        moments[15] = Moment(T2 - 1, true, true, false, false);
        moments[16] = Moment(T2, true, false, true, false);
        moments[17] = Moment(T2 + 1, true, false, true, false);
        moments[18] = Moment(uint256(T2) + 3650 days, true, false, true, false);
        moments[19] = Moment(type(uint64).max - START, true, false, true, false);
        for (uint256 i = 0; i < moments.length; ++i) {
            Moment memory moment = moments[i];
            vm.warp(START);
            Terms memory terms = newTerms(ETH, 1000);
            Escrow escrow = moment.isReady ? openAndReady(terms) : open(terms);
            vm.warp(START + moment.age);
            string memory where = vm.toString(i);
            vm.assertEq(
                works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, B))), moment.canClaim, where
            );
            vm.assertEq(
                works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, A))), moment.canRefund, where
            );
            vm.assertEq(works(buyer, address(escrow), abi.encodeCall(escrow.ready, (terms))), moment.canReady, where);
            require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.payout, (terms))), where);
            require(!works(buyer, address(escrow), abi.encodeCall(escrow.payoutTo, (terms, STRANGER))), where);
            require(!works(seller, address(escrow), abi.encodeCall(escrow.payoutTo, (terms, STRANGER))), where);
            Escrow.Side side = moment.canClaim ? Escrow.Side.Seller : Escrow.Side.Buyer;
            vm.assertEq(uint256(escrow.turn(terms)), uint256(side), where);
        }
    }

    /// The same rule for any time limits. Exactly one side can act at every second.
    function test_fuzz_exactly_one_side_can_act(uint32 t1, uint32 t2, uint40 age, bool isReady) external {
        t1 = uint32(t1 % (type(uint32).max - 1) + 1);
        t2 = uint32(uint256(t2) % (type(uint32).max - t1) + t1 + 1);
        Terms memory terms = newTerms(ETH, 1000);
        (terms.t1, terms.t2) = (t1, t2);
        Escrow escrow = isReady ? openAndReady(terms) : open(terms);
        vm.warp(START + age);
        bool canClaim = works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, B)));
        bool canRefund = works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, A)));
        require(canClaim != canRefund, "both or nobody");
        bool sellersTime = age < t2 && (isReady || age >= t1);
        vm.assertEq(canClaim, sellersTime, "whose turn");
    }

    function test_only_the_buyer_can_call_ready() external {
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = open(terms);
        address[3] memory others = [seller, STRANGER, address(factory)];
        for (uint256 i = 0; i < others.length; ++i) {
            vm.expectRevert(Escrow.NotTheBuyer.selector);
            vm.prank(others[i]);
            escrow.ready(terms);
        }
        vm.expectEmit(address(escrow));
        emit Escrow.OmbArrived();
        vm.prank(buyer);
        escrow.ready(terms);
        expectState(escrow, Escrow.State.Ready);
        vm.expectRevert(Escrow.NotNow.selector); // only once
        vm.prank(buyer);
        escrow.ready(terms);
    }

    /// Whoever wins, nothing can be done after that, at no later time and with no secret.
    function test_a_claim_or_refund_is_final() external {
        for (uint256 i = 0; i < 2; ++i) {
            vm.warp(START);
            Terms memory terms = newTerms(ETH, 1000);
            Escrow escrow = i == 0 ? openAndReady(terms) : open(terms);
            vm.expectEmit(address(escrow));
            if (i == 0) emit Escrow.Claimed(B);
            else emit Escrow.Refunded(A);
            vm.expectEmit(address(escrow));
            emit Escrow.PaidOut(i == 0 ? seller : buyer, 1000);
            if (i == 0) escrow.claim(terms, B);
            else escrow.refund(terms, A);
            uint256[5] memory ages = [uint256(0), T1 - 1, T1, T2, T2 + 1];
            for (uint256 j = 0; j < ages.length; ++j) {
                vm.warp(START + ages[j]);
                expectState(escrow, i == 0 ? Escrow.State.Claimed : Escrow.State.Refunded);
                vm.assertEq(uint256(escrow.turn(terms)), uint256(Escrow.Side.Nobody), "turn");
                require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, B))), "claim");
                require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, A))), "refund");
                require(!works(buyer, address(escrow), abi.encodeCall(escrow.ready, (terms))), "ready");
                require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.payout, (terms))), "payout");
                bytes memory elsewhere = abi.encodeCall(escrow.payoutTo, (terms, STRANGER));
                require(!works(i == 0 ? seller : buyer, address(escrow), elsewhere), "payoutTo");
            }
            vm.assertEq(seller.balance + buyer.balance, 1000 * (i + 1), "paid once");
        }
    }
}

contract SecretTest is Swaps, Vectors {
    function test_only_the_right_secret_opens() external {
        for (uint256 i = 0; i < 2; ++i) {
            Terms memory terms = newTerms(ETH, 1000);
            Escrow escrow = i == 0 ? openAndReady(terms) : open(terms);
            (uint256 right, uint256 other) = i == 0 ? (B, A) : (A, B);
            uint256 littleEndian = uint256(Textbook.reverse(bytes32(right)));
            uint256 l = Textbook.L;
            uint256[9] memory wrong =
                [0, 1, right - 1, right + 1, l - right, right + l, right + 2 * l, other, littleEndian];
            for (uint256 j = 0; j < wrong.length; ++j) {
                bool isSecret = wrong[j] != 0 && wrong[j] < l;
                vm.expectRevert(isSecret ? Escrow.WrongSecret.selector : Ed25519.NotASecret.selector);
                if (i == 0) escrow.claim(terms, wrong[j]);
                else escrow.refund(terms, wrong[j]);
            }
            expectState(escrow, i == 0 ? Escrow.State.Ready : Escrow.State.Open);
            if (i == 0) escrow.claim(terms, B);
            else escrow.refund(terms, A);
        }
    }

    function test_fuzz_a_random_number_does_not_open(uint256 number) external {
        if (number == A || number == B) return;
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = openAndReady(terms);
        require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, number))), "claim");
        vm.warp(START + T2);
        require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, number))), "refund");
    }

    /// Eight pairs of shares that make a real Ombre address, from the file that Rust and Python check, too
    function test_the_shares_of_joint_addresses_open_their_escrow() external {
        string[][] memory lines = vectors("joint", 8);
        for (uint256 i = 0; i < lines.length; ++i) {
            (uint256 a, uint256 b) = (uint256(vm.parseBytes32(lines[i][1])), uint256(vm.parseBytes32(lines[i][2])));
            Terms memory terms = newTerms(ETH, 1000);
            (terms.buyerKey, terms.sellerKey) = (this.commitment(a), this.commitment(b));
            Escrow escrow = open(terms);
            require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, b))), "b refunds");
            require(works(STRANGER, address(escrow), abi.encodeCall(escrow.refund, (terms, a))), "a does not refund");
            vm.warp(block.timestamp + T1);
            require(!works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, a))), "a claims");
            require(works(STRANGER, address(escrow), abi.encodeCall(escrow.claim, (terms, b))), "b does not claim");
        }
    }

    /// Nobody can bring other terms to an escrow, such as another receiver, another amount or other time limits.
    function test_other_terms_do_not_fit() external {
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = open(terms);
        for (uint256 i = 0; i < 9; ++i) {
            Terms memory other = changed(terms, i);
            bytes[6] memory calls = [
                abi.encodeCall(escrow.claim, (other, B)),
                abi.encodeCall(escrow.refund, (other, A)),
                abi.encodeCall(escrow.ready, (other)),
                abi.encodeCall(escrow.payout, (other)),
                abi.encodeCall(escrow.payoutTo, (other, STRANGER)),
                abi.encodeCall(escrow.turn, (other))
            ];
            for (uint256 j = 0; j < calls.length; ++j) {
                vm.prank(other.buyer);
                (bool success, bytes memory reason) = address(escrow).call(calls[j]);
                require(!success && bytes4(reason) == Escrow.WrongTerms.selector, "other terms");
            }
        }
        escrow.refund(terms, A);
    }

    /// The code that all escrows share holds nothing and answers to nobody.
    function test_the_shared_code_cannot_be_used_itself() external {
        Escrow shared = Escrow(factory.IMPLEMENTATION());
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = open(terms);
        address[4] memory senders = [buyer, seller, STRANGER, address(factory)];
        for (uint256 i = 0; i < senders.length; ++i) {
            require(!works(senders[i], address(shared), abi.encodeCall(shared.ready, (terms))), "ready");
            require(!works(senders[i], address(shared), abi.encodeCall(shared.claim, (terms, B))), "claim");
            require(!works(senders[i], address(shared), abi.encodeCall(shared.refund, (terms, A))), "refund");
            require(!works(senders[i], address(shared), abi.encodeCall(shared.payout, (terms))), "payout");
            bytes memory elsewhere = abi.encodeCall(shared.payoutTo, (terms, STRANGER));
            require(!works(senders[i], address(shared), elsewhere), "payoutTo");
            require(!works(senders[i], address(escrow), abi.encodeCall(escrow.start, ())), "start again");
            if (i == 3) continue; // the factory has no code that would do the next one
            require(!works(senders[i], address(shared), abi.encodeCall(shared.start, ())), "start the shared code");
        }
        expectState(shared, Escrow.State.None);
    }

    /// Not even the factory could start an escrow again, in any state, and so give it a new opening time.
    function test_an_escrow_starts_only_once() external {
        for (uint256 i = 0; i < 4; ++i) {
            Terms memory terms = newTerms(ETH, 1000);
            Escrow escrow = i == 1 || i == 2 ? openAndReady(terms) : open(terms);
            if (i == 2) escrow.claim(terms, B);
            if (i == 3) escrow.refund(terms, A);
            vm.expectRevert(Escrow.NotNow.selector);
            vm.prank(address(factory));
            escrow.start();
        }
    }

    /// ETH sent to an escrow by mistake comes back at once.
    function test_an_escrow_takes_no_eth_by_accident() external {
        Terms memory terms = newTerms(ETH, 1000);
        Escrow escrow = open(terms);
        vm.deal(address(this), 10);
        (bool success,) = address(escrow).call{value: 1}("");
        require(!success, "plain transfer");
        (success,) = address(escrow).call{value: 1}(abi.encodeCall(escrow.refund, (terms, A)));
        require(!success, "refund with money");
        (success,) = address(factory).call{value: 1}("");
        require(!success, "plain transfer to the factory");
    }
}
