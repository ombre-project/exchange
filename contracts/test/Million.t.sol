// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Ed25519} from "../src/Ed25519.sol";
import {Vectors} from "./Vectors.sol";

/// One million random secrets, in 16 parts that Forge runs at the same time. The results are chained into one hash for
/// each part, and tests/vectors.txt has the hashes that curve25519-dalek gives (crates/swap-keys/tests/vectors.rs).
contract MillionTest is Vectors {
    function check(uint256 part) private view {
        string[] memory line = vectors("series", 17)[part];
        uint256 first = vm.parseUint(line[1]);
        uint256 end = first + vm.parseUint(line[2]);
        bytes32 chain = 0;
        for (uint256 i = first; i < end; ++i) {
            uint256 s = uint256(keccak256(abi.encode(bytes32("Ombre Exchange series"), i))) % Ed25519.L;
            chain = keccak256(abi.encode(chain, Ed25519.commitment(s)));
        }
        vm.assertEq(chain, vm.parseBytes32(line[3]), "series");
    }

    function test_the_series_covers_one_million_secrets() external view {
        string[][] memory lines = vectors("series", 17);
        uint256 next = 0;
        for (uint256 i = 1; i < lines.length; ++i) {
            vm.assertEq(vm.parseUint(lines[i][1]), next, "first");
            next += vm.parseUint(lines[i][2]);
        }
        vm.assertEq(next, 1_000_000, "secrets");
    }

    // forgefmt: disable-start
    function test_first_1000() external view { check(0); }
    function test_part_01() external view { check(1); }
    function test_part_02() external view { check(2); }
    function test_part_03() external view { check(3); }
    function test_part_04() external view { check(4); }
    function test_part_05() external view { check(5); }
    function test_part_06() external view { check(6); }
    function test_part_07() external view { check(7); }
    function test_part_08() external view { check(8); }
    function test_part_09() external view { check(9); }
    function test_part_10() external view { check(10); }
    function test_part_11() external view { check(11); }
    function test_part_12() external view { check(12); }
    function test_part_13() external view { check(13); }
    function test_part_14() external view { check(14); }
    function test_part_15() external view { check(15); }
    function test_part_16() external view { check(16); }
    // forgefmt: disable-end
}
