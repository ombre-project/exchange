// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

// Stand-ins for the contracts through which transactions get into Arbitrum One from Ethereum. The tests of
// crates/swap-nodes use them on a chain of their own. They have the same functions and events as the real ones, as far
// as the program uses them, and check the same things. They are written anew, because the license of the real ones does
// not allow copying them.

/// Keeps the messages in order. Everything here is as in `Bridge`, the inbox and the sequencer's inbox together.
contract Bridge {
    struct Message {
        uint8 kind;
        address sender;
        uint64 blockNumber;
        uint64 time;
        uint256 baseFee;
        bytes32 dataHash;
    }

    event MessageDelivered(
        uint256 indexed messageIndex,
        bytes32 indexed beforeInboxAcc,
        address inbox,
        uint8 kind,
        address sender,
        bytes32 messageDataHash,
        uint256 baseFeeL1,
        uint64 timestamp
    );

    Message[] public messages;

    function enqueue(uint8 kind, address sender, bytes32 dataHash) external returns (uint256 index) {
        index = messages.length;
        messages.push(Message(kind, sender, uint64(block.number), uint64(block.timestamp), block.basefee, dataHash));
        bytes32 old = keccak256(abi.encode(index)); // the real one chains the hashes of all messages here
        emit MessageDelivered(index, old, msg.sender, kind, sender, dataHash, block.basefee, uint64(block.timestamp));
    }
}

contract Inbox {
    Bridge private immutable BRIDGE;

    event InboxMessageDelivered(uint256 indexed messageNum, bytes data);

    constructor(Bridge bridge) {
        BRIDGE = bridge;
    }

    function sendL2Message(bytes calldata message) external returns (uint256 index) {
        // The real one shifts the sender, so that no contract on Ethereum has the same address on Arbitrum.
        address sender = address(uint160(msg.sender) + uint160(0x1111000000000000000000000000000000001111));
        index = BRIDGE.enqueue(3, sender, keccak256(message));
        emit InboxMessageDelivered(index, message);
    }
}

contract SequencerInbox {
    Bridge private immutable BRIDGE;
    uint64 private constant DELAY = 7200;
    uint64 private constant DELAY_SECONDS = 24 hours;
    uint256 public totalDelayedMessagesRead;

    error DelayedBackwards();
    error ForceIncludeBlockTooSoon();
    error ForceIncludeTimeTooSoon();
    error IncorrectMessagePreimage();

    constructor(Bridge bridge) {
        BRIDGE = bridge;
    }

    function forceInclusionDeadline(uint64 blockNumber) external pure returns (uint64) {
        return blockNumber + DELAY;
    }

    function forceInclusion(
        uint256 count,
        uint8 kind,
        uint64[2] calldata blockAndTime,
        uint256 baseFee,
        address sender,
        bytes32 dataHash
    ) external {
        if (count <= totalDelayedMessagesRead) revert DelayedBackwards();
        if (blockAndTime[0] + DELAY >= block.number) revert ForceIncludeBlockTooSoon();
        // Older versions have this rule. It matters when Ethereum's blocks come faster than usual.
        if (blockAndTime[1] + DELAY_SECONDS >= block.timestamp) revert ForceIncludeTimeTooSoon();
        bytes32 given = keccak256(abi.encode(kind, sender, blockAndTime[0], blockAndTime[1], baseFee, dataHash));
        if (given != _hash(count - 1)) revert IncorrectMessagePreimage();
        totalDelayedMessagesRead = count;
    }

    /// The sequencer takes messages out by itself.
    function take(uint256 count) external {
        totalDelayedMessagesRead = count;
    }

    function _hash(uint256 index) private view returns (bytes32) {
        (uint8 kind, address sender, uint64 number, uint64 time, uint256 baseFee, bytes32 dataHash) =
            BRIDGE.messages(index);
        return keccak256(abi.encode(kind, sender, number, time, baseFee, dataHash));
    }
}

/// Arbitrum's node answers such calls itself. There is no such contract on the chain.
contract NodeInterface {
    function gasEstimateL1Component(address, bool, bytes calldata data)
        external
        pure
        returns (uint64 gasEstimateForL1, uint256 baseFee, uint256 l1BaseFeeEstimate)
    {
        return (uint64(16 * data.length), 20_000_000, 1_000_000_000);
    }
}
