// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

import {Ed25519} from "../src/Ed25519.sol";
import {Cheats} from "./Vm.sol";

/// Reads tests/vectors.txt, the file that the Rust library and tests/reference.py check, too.
abstract contract Vectors is Cheats {
    /// The fields of every line of one kind. The number of lines is fixed, so that a cut-off file cannot pass.
    function vectors(string memory kind, uint256 count) internal view returns (string[][] memory found) {
        string[] memory lines = vm.split(vm.readFile("../tests/vectors.txt"), "\n");
        found = new string[][](count);
        uint256 n = 0;
        for (uint256 i = 0; i < lines.length; ++i) {
            string[] memory fields = vm.split(lines[i], " ");
            if (keccak256(bytes(fields[0])) != keccak256(bytes(kind))) continue;
            require(n < count, "more lines than expected");
            found[n++] = fields;
        }
        vm.assertEq(n, count, kind);
    }

    /// Internal functions cannot be caught, so this calls the library from outside.
    function commitment(uint256 s) external view returns (bytes32) {
        return Ed25519.commitment(s);
    }

    function isRefused(uint256 s) internal view returns (bool) {
        try this.commitment(s) returns (bytes32) {
            return false;
        } catch (bytes memory reason) {
            return bytes4(reason) == Ed25519.NotASecret.selector;
        }
    }
}
