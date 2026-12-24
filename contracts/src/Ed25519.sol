// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// Computes public keys on Ombre's own curve, Ed25519. The formulas and their letters are those of RFC 8032,
/// section 5.1.4. They hold for every pair of points on this curve, so there are no special cases.
library Ed25519 {
    /// The prime of the field: 2^255 - 19.
    uint256 internal constant P = 0x7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed;
    /// The order of the base point G: 2^252 + 27742317777372353535851937790883648493.
    uint256 internal constant L = 0x1000000000000000000000000000000014def9dea2f79cd65812631a5cf5d3ed;

    // G = (x, y) in the form that the additions need: y + x, y - x and 2 * d * x * y.
    uint256 private constant G_SUM = 0x07cf9d3a33d4ba65270b4898643d42c2cf932dc6fb8c0e192fbc93c6f58c3b85;
    uint256 private constant G_DIFFERENCE = 0x44fd2f9298f81267a5c18434688f8a09fd399f05d140beb39d103905d740913e;
    uint256 private constant G_PRODUCT = 0x6f117b689f0c65a85a1b7dcbdd43598c26d9e823ccaac49eabc91205877aaa68;

    /// A secret is a number from 1 to L - 1.
    error NotASecret();

    /// The Keccak-256 hash of the public key s * G in its 32-byte Ombre encoding.
    function commitment(uint256 s) internal view returns (bytes32) {
        if (s == 0 || s >= L) revert NotASecret();
        return keccak256(abi.encode(publicKey(s)));
    }

    /// The public key s * G in its 32-byte Ombre encoding, for any s below 2^253.
    function publicKey(uint256 s) internal view returns (bytes32) {
        // The point (x / z, y / z). It starts as the identity, (0, 1).
        uint256 x = 0;
        uint256 y = 1;
        uint256 z = 1;
        // Every value below is smaller than P. So a sum of two of them is smaller than 2 * P = 2^256 - 38 and cannot
        // overflow.
        unchecked {
            for (uint256 bit = 1 << 252; bit != 0; bit >>= 1) {
                // Double the point.
                uint256 a = mulmod(x, x, P);
                uint256 b = mulmod(y, y, P);
                uint256 h = addmod(a, b, P);
                uint256 e = addmod(h, P - mulmod(x + y, x + y, P), P);
                uint256 g = addmod(a, P - b, P);
                uint256 f = addmod(mulmod(z + z, z, P), g, P);
                x = mulmod(e, f, P);
                y = mulmod(g, h, P);
                z = mulmod(f, g, P);
                if (s & bit != 0) {
                    // Add G. The doubling left t = x * y / z as e * h.
                    uint256 c = mulmod(mulmod(e, h, P), G_PRODUCT, P);
                    a = mulmod(y + P - x, G_DIFFERENCE, P);
                    b = mulmod(y + x, G_SUM, P);
                    e = addmod(b, P - a, P);
                    f = addmod(z + z, P - c, P);
                    g = addmod(z + z, c, P);
                    h = addmod(b, a, P);
                    x = mulmod(e, f, P);
                    y = mulmod(g, h, P);
                    z = mulmod(f, g, P);
                }
            }
        }
        // The encoding is y with the lowest bit of x on top, in little-endian order.
        z = invert(z);
        return littleEndian(mulmod(y, z, P) | mulmod(x, z, P) << 255);
    }

    /// 1 / z = z^(P - 2) mod P, computed by the precompiled contract at address 5 (EIP-198).
    function invert(uint256 z) private view returns (uint256) {
        (bool success, bytes memory result) = address(5).staticcall(abi.encode(32, 32, 32, z, P - 2, P));
        require(success && result.length == 32);
        return abi.decode(result, (uint256));
    }

    function littleEndian(uint256 n) private pure returns (bytes32) {
        uint256 reversed = 0;
        for (uint256 i = 0; i < 32; ++i) {
            reversed = reversed << 8 | n & 0xff;
            n >>= 8;
        }
        return bytes32(reversed);
    }
}
