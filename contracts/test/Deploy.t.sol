// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Escrow} from "../src/Escrow.sol";
import {EscrowFactory} from "../src/EscrowFactory.sol";
import {Terms} from "../src/Terms.sol";
import {Swaps} from "./Swaps.sol";
import {TestUsdt} from "./TestUsdt.sol";

/// The factory and the test token go onto a chain through the deterministic deployment proxy. So their addresses follow
/// from their code alone, everybody can put them there, and nobody can put anything else there. The program knows these
/// addresses before the contracts exist.
///
/// The folder deploy holds the code that creates them. After a change, `forge inspect EscrowFactory bytecode >
/// deploy/EscrowFactory.hex` writes it anew, and the new address belongs in crates/swap-engine/src/profile.rs.
contract DeployTest is Swaps {
    /// https://github.com/Arachnid/deterministic-deployment-proxy. Its code is here, so that no network is needed.
    address private constant PROXY = 0x4e59b44847b379578588920cA78FbF26c0B4956C;
    bytes private constant PROXY_CODE =
        hex"7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe03601600081602082378035828234f58015156039578182fd5b8082525050506014600cf3";

    address private constant FACTORY = 0x2bECC592A977064D925A902243520D00dBc49340;
    address private constant TEST_USDT = 0xe941187eA6215d71F0B55E17B6592Cc8e319EBC9;

    function stored(string memory name) private view returns (bytes memory) {
        string memory text = vm.readFile(string.concat("deploy/", name, ".hex"));
        return vm.parseBytes(vm.split(text, "\n")[0]);
    }

    function test_the_stored_code_is_that_of_the_sources() public view {
        vm.assertEq(keccak256(stored("EscrowFactory")), keccak256(type(EscrowFactory).creationCode), "factory");
        vm.assertEq(keccak256(stored("TestUsdt")), keccak256(type(TestUsdt).creationCode), "test token");
    }

    function put(address sender, bytes memory code) private returns (bool success, address created) {
        vm.prank(sender);
        bytes memory answer;
        (success, answer) = PROXY.call(abi.encodePacked(bytes32(0), code));
        if (success) created = address(bytes20(answer));
    }

    function test_everybody_can_put_them_at_their_addresses_and_only_once() public {
        vm.etch(PROXY, PROXY_CODE);
        uint256 before = vm.snapshotState();
        for (uint160 sender = 1; sender < 3; ++sender) {
            (bool success, address created) = put(address(sender), stored("EscrowFactory"));
            vm.assertEq(success, true, "the factory");
            vm.assertEq(created, FACTORY, "address of the factory");
            (success, created) = put(address(sender), stored("TestUsdt"));
            vm.assertEq(success, true, "the test token");
            vm.assertEq(created, TEST_USDT, "address of the test token");
            (success,) = put(address(sender), stored("EscrowFactory"));
            vm.assertEq(success, false, "a second time");
            if (sender == 1) require(vm.revertToState(before), "undo");
        }
        vm.assertEq(
            EscrowFactory(FACTORY).IMPLEMENTATION(), vm.computeCreateAddress(FACTORY, 1), "the code of the escrows"
        );
        vm.assertEq(FACTORY.code.length, address(factory).code.length, "the same contract as in the other tests");
    }

    /// A whole swap with the test token.
    function test_the_test_token_works_in_a_swap() public {
        TestUsdt token = new TestUsdt();
        Terms memory terms = newTerms(address(token), 40e6);
        token.mint(buyer, 100e6);
        vm.prank(buyer);
        token.approve(address(factory), 40e6);
        Escrow escrow = openAs(buyer, terms);
        vm.prank(buyer);
        escrow.ready(terms);
        escrow.claim(terms, B);
        vm.assertEq(token.balanceOf(buyer), 60e6, "buyer");
        vm.assertEq(token.balanceOf(seller), 40e6, "seller");
        vm.assertEq(token.balanceOf(address(escrow)), 0, "escrow");
        vm.assertEq(token.totalSupply(), 100e6, "all together");
        vm.assertEq(token.allowance(buyer, address(factory)), 0, "allowance");
    }

    function test_the_test_token_has_the_habits_of_usdt() public {
        TestUsdt token = new TestUsdt();
        vm.assertEq(token.decimals(), 6, "decimals");
        token.mint(buyer, 1_000_000e6);
        vm.expectRevert("a million at most");
        token.mint(buyer, 1_000_000e6 + 1);

        vm.prank(buyer);
        token.approve(STRANGER, 5);
        vm.prank(buyer);
        vm.expectRevert("set it to 0 first");
        token.approve(STRANGER, 6);
        vm.prank(buyer);
        token.approve(STRANGER, 0);
        vm.prank(buyer);
        token.approve(STRANGER, 6);

        // The calls return nothing at all.
        vm.prank(STRANGER);
        (bool success, bytes memory answer) =
            address(token).call(abi.encodeCall(token.transferFrom, (buyer, seller, 6)));
        vm.assertEq(success, true, "transferFrom");
        vm.assertEq(answer.length, 0, "answer");
        vm.assertEq(token.balanceOf(seller), 6, "seller");
        vm.expectRevert();
        token.transferFrom(buyer, seller, 1);
        vm.prank(seller);
        vm.expectRevert();
        token.transfer(buyer, 7);
    }
}
