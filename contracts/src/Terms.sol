// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// What an escrow is bound to, from the moment it opens until the end.
struct Terms {
    /// Pays into the escrow and gets any refund.
    address buyer;
    /// Gets the payment.
    address seller;
    /// The token, or 0 for ETH.
    address asset;
    /// The payment, in the smallest unit of the asset.
    uint256 amount;
    /// Keccak-256 hash of the buyer's public share. Its secret, a, opens the refund.
    bytes32 buyerKey;
    /// Keccak-256 hash of the seller's public share. Its secret, b, opens the claim.
    bytes32 sellerKey;
    /// Seconds after the opening.
    uint32 t1;
    /// Seconds after the opening.
    uint32 t2;
    /// The identifier that both sides agreed on. It contains random values, so no two swaps have the same terms.
    bytes32 dealId;
}

/// Escrows are minimal proxies (EIP-1167): 45 bytes of code that run the code of one shared contract. The address of
/// an escrow is made from its terms (CREATE2), so the terms need not be stored, and nobody can bring other ones.
library EscrowAddress {
    function creationCode(address implementation) internal pure returns (bytes memory) {
        return abi.encodePacked(
            hex"3d602d80600a3d3981f3363d3d373d3d3d363d73", implementation, hex"5af43d82803e903d91602b57fd5bf3"
        );
    }

    function salt(Terms calldata terms) internal pure returns (bytes32) {
        return keccak256(abi.encode(terms));
    }

    function compute(address factory, address implementation, Terms calldata terms) internal pure returns (address) {
        bytes32 codeHash = keccak256(creationCode(implementation));
        return address(uint160(uint256(keccak256(abi.encodePacked(hex"ff", factory, salt(terms), codeHash)))));
    }
}
