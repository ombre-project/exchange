// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// The commands of Forge that these tests use. With this list, the tests need no library.
interface Vm {
    struct SignedDelegation {
        uint8 v;
        bytes32 r;
        bytes32 s;
        uint64 nonce;
        address implementation;
    }

    function addr(uint256 key) external pure returns (address);
    function assertEq(uint256 got, uint256 expected, string calldata what) external pure;
    function assertEq(address got, address expected, string calldata what) external pure;
    function assertEq(bytes32 got, bytes32 expected, string calldata what) external pure;
    function assertEq(bool got, bool expected, string calldata what) external pure;
    function clearMockedCalls() external;
    function computeCreateAddress(address creator, uint256 nonce) external pure returns (address);
    function deal(address who, uint256 balance) external;
    function etch(address target, bytes calldata code) external;
    function expectEmit(address emitter) external;
    function expectRevert() external;
    function expectRevert(bytes4 reason) external;
    function expectRevert(bytes calldata reason) external;
    function mockCall(address target, bytes calldata start, bytes calldata answer) external;
    function mockCallRevert(address target, bytes calldata start, bytes calldata answer) external;
    function parseBytes(string calldata text) external pure returns (bytes memory);
    function parseBytes32(string calldata text) external pure returns (bytes32);
    function parseUint(string calldata text) external pure returns (uint256);
    function prank(address sender) external;
    function readFile(string calldata path) external view returns (string memory);
    function revertToState(uint256 id) external returns (bool);
    function signAndAttachDelegation(address implementation, uint256 key) external returns (SignedDelegation memory);
    function snapshotState() external returns (uint256 id);
    function split(string calldata text, string calldata separator) external pure returns (string[] memory);
    function toString(uint256 number) external pure returns (string memory);
    function warp(uint256 time) external;
}

abstract contract Cheats {
    Vm internal constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
}
