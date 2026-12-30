// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// A token for rehearsals on test networks. It is worth nothing, because everybody can make as much of it as they want.
///
/// It has the habits that USDT has on Ethereum: its calls return nothing, and an approval can only change from or to 0.
/// A program that copes with that copes with the other tokens, too.
contract TestUsdt {
    string public constant name = "Worthless Test USDT";
    string public constant symbol = "tUSDT";
    uint8 public constant decimals = 6;

    uint256 public totalSupply;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    event Transfer(address indexed from, address indexed to, uint256 amount);
    event Approval(address indexed owner, address indexed spender, uint256 amount);

    /// Makes at most a million at a time. Otherwise somebody could make so much that no sum fits any more.
    function mint(address to, uint256 amount) external {
        require(amount <= 1_000_000e6, "a million at most");
        totalSupply += amount;
        balanceOf[to] += amount;
        emit Transfer(address(0), to, amount);
    }

    function approve(address spender, uint256 amount) external {
        require(amount == 0 || allowance[msg.sender][spender] == 0, "set it to 0 first");
        allowance[msg.sender][spender] = amount;
        emit Approval(msg.sender, spender, amount);
    }

    function transfer(address to, uint256 amount) external {
        _move(msg.sender, to, amount);
    }

    function transferFrom(address from, address to, uint256 amount) external {
        allowance[from][msg.sender] -= amount;
        _move(from, to, amount);
    }

    function _move(address from, address to, uint256 amount) private {
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
        emit Transfer(from, to, amount);
    }
}
