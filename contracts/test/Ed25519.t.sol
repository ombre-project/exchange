// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Ed25519} from "../src/Ed25519.sol";
import {Textbook} from "./Textbook.sol";
import {Vectors} from "./Vectors.sol";

contract Ed25519Test is Vectors {
    function test_shares_have_the_expected_keys_and_commitments() external view {
        string[][] memory shares = vectors("share", 99);
        for (uint256 i = 0; i < shares.length; ++i) {
            uint256 s = uint256(vm.parseBytes32(shares[i][1]));
            vm.assertEq(Ed25519.publicKey(s), vm.parseBytes32(shares[i][2]), shares[i][1]);
            vm.assertEq(Ed25519.commitment(s), vm.parseBytes32(shares[i][3]), shares[i][1]);
        }
    }

    function test_numbers_that_are_no_secrets_are_refused() external view {
        string[][] memory bad = vectors("bad-secret", 11);
        for (uint256 i = 0; i < bad.length; ++i) {
            require(isRefused(uint256(vm.parseBytes32(bad[i][1]))), bad[i][2]);
        }
        for (uint256 k = 253; k < 256; ++k) {
            require(isRefused(2 ** k - 1) && isRefused(2 ** k) && isRefused(2 ** k + 1), "above L");
        }
        require(!isRefused(1) && !isRefused(Ed25519.L - 1), "1 and L - 1 are secrets");
    }

    /// The contract never decodes a key, but it must make only keys that Ombre's side accepts.
    function test_keys_are_canonical() external view {
        string[][] memory bad = vectors("bad-point", 63);
        for (uint256 i = 0; i < bad.length; ++i) {
            require(!Textbook.isUsable(vm.parseBytes32(bad[i][1])), bad[i][2]);
        }
        string[][] memory shares = vectors("share", 99);
        for (uint256 i = 0; i < shares.length; ++i) {
            require(Textbook.isUsable(Ed25519.publicKey(uint256(vm.parseBytes32(shares[i][1])))), shares[i][1]);
        }
    }

    /// 2^k - 1, 2^k and 2^k + 1 for every k from 1 to 252, and L - 2^k for every k below 252.
    function test_numbers_next_to_powers_of_two() external view {
        string[] memory line = vectors("powers", 1)[0];
        bytes32 chain = 0;
        uint256 count = 0;
        for (uint256 k = 1; k <= 252; ++k) {
            for (uint256 s = 2 ** k - 1; s <= 2 ** k + 1; ++s) {
                chain = keccak256(abi.encode(chain, Ed25519.commitment(s)));
                ++count;
            }
        }
        for (uint256 k = 0; k < 252; ++k) {
            chain = keccak256(abi.encode(chain, Ed25519.commitment(Ed25519.L - 2 ** k)));
            ++count;
        }
        vm.assertEq(count, vm.parseUint(line[1]), "how many");
        vm.assertEq(chain, vm.parseBytes32(line[2]), "powers");
    }

    function test_fuzz_agrees_with_the_definition_of_the_curve(uint256 s) external view {
        s = s % (Ed25519.L - 1) + 1;
        bytes32 key = Ed25519.publicKey(s);
        vm.assertEq(key, Textbook.encode(Textbook.multiply(s, Textbook.base())), "key");
        require(Textbook.isUsable(key), "usable");
    }

    function test_fuzz_only_numbers_from_1_to_L_minus_1_are_secrets(uint256 s) external view {
        vm.assertEq(isRefused(s), s == 0 || s >= Ed25519.L, "refused");
    }

    /// The most expensive secret has the most ones. The program must reserve enough ETH for it.
    function test_gas_is_bounded() external view {
        uint256 before = gasleft();
        this.commitment(2 ** 252 - 1);
        require(before - gasleft() < 175_000, "more gas than expected");
    }
}
