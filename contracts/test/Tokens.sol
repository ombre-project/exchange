// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// The books of a test token, with the powers that the issuers of USDC and USDT have: they can pause everything and
/// freeze single addresses.
abstract contract Ledger {
    mapping(address => uint256) internal held;
    mapping(address => mapping(address => uint256)) public allowance;
    mapping(address => bool) public frozen;
    bool public paused;

    function balanceOf(address owner) public view virtual returns (uint256) {
        return held[owner];
    }

    function mint(address to, uint256 amount) external {
        held[to] += amount;
    }

    function pause(bool on) external {
        paused = on;
    }

    function freeze(address who, bool on) external {
        frozen[who] = on;
    }

    function _move(address from, address to, uint256 amount) internal virtual {
        require(!paused && !frozen[from] && !frozen[to], "blocked");
        held[from] -= amount;
        held[to] += amount;
    }

    function _spend(address from, uint256 amount) internal {
        allowance[from][msg.sender] -= amount;
    }
}

/// Like USDC, DAI and USDS: returns true, and reverts if something is wrong.
contract Token is Ledger {
    function approve(address spender, uint256 amount) external returns (bool) {
        allowance[msg.sender][spender] = amount;
        return true;
    }

    function transfer(address to, uint256 amount) external virtual returns (bool) {
        _move(msg.sender, to, amount);
        return true;
    }

    function transferFrom(address from, address to, uint256 amount) external virtual returns (bool) {
        _spend(from, amount);
        _move(from, to, amount);
        return true;
    }
}

/// Like USDT on Ethereum: returns nothing, changes an approval only from or to 0, and can take a fee.
contract Usdt is Ledger {
    uint256 public fee;

    function setFee(uint256 perTenThousand) external {
        fee = perTenThousand;
    }

    function approve(address spender, uint256 amount) external {
        require(amount == 0 || allowance[msg.sender][spender] == 0, "set it to 0 first");
        allowance[msg.sender][spender] = amount;
    }

    function transfer(address to, uint256 amount) external {
        _move(msg.sender, to, amount);
    }

    function transferFrom(address from, address to, uint256 amount) external {
        _spend(from, amount);
        _move(from, to, amount);
    }

    function _move(address from, address to, uint256 amount) internal override {
        super._move(from, to, amount);
        uint256 cut = amount * fee / 10_000;
        held[to] -= cut;
        held[address(this)] += cut;
    }
}

/// Returns false where others revert.
contract PoliteToken is Token {
    function transfer(address to, uint256 amount) external override returns (bool) {
        if (paused || held[msg.sender] < amount) return false;
        _move(msg.sender, to, amount);
        return true;
    }

    function transferFrom(address from, address to, uint256 amount) external override returns (bool) {
        if (paused || held[from] < amount || allowance[from][msg.sender] < amount) return false;
        _spend(from, amount);
        _move(from, to, amount);
        return true;
    }
}

/// Says that it has moved the tokens, but moves none.
contract LyingToken is Token {
    function transferFrom(address, address, uint256) external pure override returns (bool) {
        return true;
    }
}

/// Keeps the smallest unit of every transfer.
contract FeeOnTransfer is Token {
    function _move(address from, address to, uint256 amount) internal override {
        super._move(from, to, amount);
        held[to] -= 1;
        held[address(this)] += 1;
    }
}

/// Adds one unit to every transfer.
contract BonusOnTransfer is Token {
    function _move(address from, address to, uint256 amount) internal override {
        super._move(from, to, amount);
        held[to] += 1;
    }
}

/// Works, but writes something down whenever somebody asks for a balance.
contract RestlessToken {
    mapping(address => uint256) private held;
    uint256 public questions;

    function mint(address to, uint256 amount) external {
        held[to] += amount;
    }

    function approve(address, uint256) external pure {}

    function transferFrom(address from, address to, uint256 amount) external {
        held[from] -= amount;
        held[to] += amount;
    }

    function balanceOf(address owner) external returns (uint256) {
        ++questions;
        return held[owner];
    }
}

/// Everybody's balance grows or shrinks without a transfer, as with stETH or AMPL.
contract RebasingToken is Token {
    uint256 public percent = 100;

    function rebase(uint256 percent_) external {
        percent = percent_;
    }

    function balanceOf(address owner) public view override returns (uint256) {
        return held[owner] * percent / 100;
    }

    function _move(address from, address to, uint256 amount) internal override {
        super._move(from, to, amount * 100 / percent);
    }
}

interface Hooked {
    function onTokens() external;
}

/// Calls the sender before a transfer and the receiver after it, as ERC-777 does.
contract HookToken is Token {
    function _move(address from, address to, uint256 amount) internal override {
        _call(from);
        super._move(from, to, amount);
        _call(to);
    }

    function _call(address who) private {
        if (who.code.length > 45) Hooked(who).onTokens();
    }
}

/// Gives every call the same answer.
contract Answer {
    bool private fails;
    bytes private answer;

    constructor(bool fails_, bytes memory answer_) {
        (fails, answer) = (fails_, answer_);
    }

    fallback() external {
        bytes memory data = answer;
        bool reverts = fails;
        assembly {
            if reverts { revert(add(data, 32), mload(data)) }
            return(add(data, 32), mload(data))
        }
    }
}

// ---------------------------------------------------------- Accounts that receive ETH. EIP-7702 can give such code to
// an ordinary account, too.

/// Needs far more than the 2300 gas that transfer() and send() give.
contract BusyReceiver {
    uint256 public count;
    uint256[8] private notes;

    receive() external payable {
        ++count;
        for (uint256 i = 0; i < 8; ++i) {
            notes[i] = msg.value + i;
        }
    }
}

contract RefusingReceiver {
    receive() external payable {
        revert("no");
    }
}

contract GasBurner {
    receive() external payable {
        while (true) {}
    }
}

/// Answers with 300,000 zeros. Copying them would cost a caller more than 200,000 gas.
contract LongAnswer {
    receive() external payable {
        assembly {
            return(0, 300000)
        }
    }
}
