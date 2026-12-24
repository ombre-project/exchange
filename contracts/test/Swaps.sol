// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Escrow} from "../src/Escrow.sol";
import {EscrowFactory} from "../src/EscrowFactory.sol";
import {Terms} from "../src/Terms.sol";
import {Ledger} from "./Tokens.sol";
import {Cheats} from "./Vm.sol";

/// What the tests of the escrow share: a buyer, a seller, their secrets, and an escrow that opens with one call.
abstract contract Swaps is Cheats {
    uint256 internal constant START = 1_800_000_000; // block_timestamp in foundry.toml
    uint32 internal constant T1 = 30 hours;
    uint32 internal constant T2 = 56 hours;
    uint256 internal constant ETHER = 1e18;
    address internal constant ETH = address(0);
    address internal constant STRANGER = address(0x57A);

    // Two shares from tests/vectors.txt, with the commitments that Rust and Python computed.
    uint256 internal constant A = 0x02292f3d1694172e7e928b8fd6bbb8b6a9d56046b6e4d01439c9c8b46a840cd4;
    uint256 internal constant B = 0x02b5c114547373735291ebae1cd786b4cf0689a17d62ad3944398b863748a7f6;
    bytes32 internal constant A_KEY = 0xb78ca94d3e789dc46ae6d15c3315c85e2be9a94bb1611c557bd8f8b435e36997;
    bytes32 internal constant B_KEY = 0xf45fa891343707db8a92cec42a4178a78d9177348d76728bf59f4bb716978422;

    // The keys of the two EVM accounts.
    uint256 internal constant BUYER_KEY = 0xB0B;
    uint256 internal constant SELLER_KEY = 0x5E11;
    address internal buyer = vm.addr(BUYER_KEY);
    address internal seller = vm.addr(SELLER_KEY);

    EscrowFactory internal factory = new EscrowFactory();
    uint256 private deals;

    function newTerms(address asset, uint256 amount) internal returns (Terms memory) {
        return Terms(buyer, seller, asset, amount, A_KEY, B_KEY, T1, T2, keccak256(abi.encode("deal", ++deals)));
    }

    /// The same terms with one of the nine fields changed
    function changed(Terms memory terms, uint256 field) internal pure returns (Terms memory other) {
        other = abi.decode(abi.encode(terms), (Terms));
        if (field == 0) other.buyer = STRANGER;
        if (field == 1) other.seller = STRANGER;
        if (field == 2) other.asset = STRANGER;
        if (field == 3) other.amount += 1;
        if (field == 4) other.buyerKey ^= bytes32(uint256(1));
        if (field == 5) other.sellerKey ^= bytes32(uint256(1));
        if (field == 6) other.t1 += 1;
        if (field == 7) other.t2 += 1;
        if (field == 8) other.dealId ^= bytes32(uint256(1));
    }

    /// Gives the buyer what the terms ask for, and the factory the approval to take it.
    function fund(Terms memory terms) internal {
        if (terms.asset == ETH) {
            vm.deal(terms.buyer, terms.buyer.balance + terms.amount);
        } else {
            Ledger(terms.asset).mint(terms.buyer, terms.amount);
            approve(terms.asset, terms.buyer, terms.amount);
        }
    }

    /// Works for tokens that return true and for tokens that return nothing.
    function approve(address token, address owner, uint256 amount) internal {
        vm.prank(owner);
        (bool success,) = token.call(abi.encodeWithSignature("approve(address,uint256)", address(factory), amount));
        require(success, "approve");
    }

    /// Opens an escrow as the buyer, without giving the buyer any money.
    function openAs(address sender, Terms memory terms) internal returns (Escrow) {
        uint256 value = terms.asset == ETH ? terms.amount : 0;
        vm.prank(sender);
        return Escrow(factory.open{value: value}(terms, block.timestamp, block.timestamp));
    }

    function open(Terms memory terms) internal returns (Escrow) {
        fund(terms);
        return openAs(terms.buyer, terms);
    }

    /// An open escrow that the buyer has already marked as ready, so that the seller can claim.
    function openAndReady(Terms memory terms) internal returns (Escrow escrow) {
        escrow = open(terms);
        vm.prank(terms.buyer);
        escrow.ready(terms);
    }

    function balance(address asset, address owner) internal view returns (uint256) {
        return asset == ETH ? owner.balance : Ledger(asset).balanceOf(owner);
    }

    function expectState(Escrow escrow, Escrow.State state) internal view {
        vm.assertEq(uint256(escrow.state()), uint256(state), "state");
    }

    /// Makes a call that may fail, and undoes it.
    function works(address sender, address target, bytes memory data) internal returns (bool success) {
        uint256 before = vm.snapshotState();
        vm.prank(sender);
        (success,) = target.call(data);
        require(vm.revertToState(before), "undo");
    }
}
