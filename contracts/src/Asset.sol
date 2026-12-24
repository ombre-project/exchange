// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

interface IERC20 {
    function balanceOf(address owner) external view returns (uint256);
    function transfer(address to, uint256 amount) external returns (bool);
    function transferFrom(address from, address to, uint256 amount) external returns (bool);
}

/// Moves ETH and tokens. The asset 0 stands for ETH. Nothing in here reverts: the caller sees whether it worked.
library Asset {
    /// What `owner` has. A token that does not answer counts as 0, and so does one that tries to change something.
    function balance(address asset, address owner) internal view returns (uint256 amount) {
        if (asset == address(0)) return owner.balance;
        bytes memory data = abi.encodeCall(IERC20.balanceOf, (owner));
        assembly ("memory-safe") {
            let success := staticcall(gas(), asset, add(data, 32), mload(data), 0, 32)
            if and(success, gt(returndatasize(), 31)) { amount := mload(0) }
        }
    }

    function transfer(address asset, address to, uint256 amount) internal returns (bool) {
        if (asset == address(0)) {
            (bool success,,) = _call(to, amount, "");
            return success;
        }
        return _done(asset, abi.encodeCall(IERC20.transfer, (to, amount)));
    }

    function transferFrom(address token, address from, address to, uint256 amount) internal returns (bool) {
        return _done(token, abi.encodeCall(IERC20.transferFrom, (from, to, amount)));
    }

    /// Tokens return true. Some, like USDT, return nothing, and some return false where others revert.
    function _done(address token, bytes memory data) private returns (bool) {
        (bool success, uint256 size, uint256 word) = _call(token, 0, data);
        return success && (size == 0 || word == 1);
    }

    /// A plain call with all the gas that is left. It reads at most 32 bytes of the answer. Solidity's own call would
    /// copy the whole answer, and a very long one could use up the gas.
    function _call(address to, uint256 value, bytes memory data)
        private
        returns (bool success, uint256 size, uint256 word)
    {
        assembly ("memory-safe") {
            mstore(0, 0)
            success := call(gas(), to, value, add(data, 32), mload(data), 0, 32)
            size := returndatasize()
            word := mload(0)
        }
    }
}
