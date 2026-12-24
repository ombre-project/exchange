// SPDX-License-Identifier: BSD-3-Clause
pragma solidity 0.8.39;

/// Ed25519 straight from the definition of the curve, in plain (x, y) coordinates. It is slow, and it shares nothing
/// with src/Ed25519.sol, so the two can check each other. tests/reference.py does the same in Python.
library Textbook {
    uint256 internal constant P = 2 ** 255 - 19;
    uint256 internal constant L = 2 ** 252 + 27742317777372353535851937790883648493;

    struct Point {
        uint256 x;
        uint256 y;
    }

    function power(uint256 number, uint256 exponent) internal view returns (uint256) {
        (bool success, bytes memory result) = address(5).staticcall(abi.encode(32, 32, 32, number, exponent, P));
        require(success, "modexp");
        return abi.decode(result, (uint256));
    }

    /// d = -121665 / 121666
    function d() internal view returns (uint256) {
        return mulmod(P - 121665, power(121666, P - 2), P);
    }

    function add(Point memory a, Point memory b, uint256 d_) internal view returns (Point memory) {
        uint256 xx = mulmod(a.x, b.x, P);
        uint256 yy = mulmod(a.y, b.y, P);
        uint256 k = mulmod(d_, mulmod(xx, yy, P), P);
        uint256 x = addmod(mulmod(a.x, b.y, P), mulmod(a.y, b.x, P), P);
        return Point(
            mulmod(x, power(addmod(1, k, P), P - 2), P), mulmod(addmod(yy, xx, P), power(addmod(1, P - k, P), P - 2), P)
        );
    }

    function multiply(uint256 n, Point memory point) internal view returns (Point memory result) {
        uint256 d_ = d();
        result = Point(0, 1);
        while (n != 0) {
            if (n & 1 != 0) result = add(result, point, d_);
            point = add(point, point, d_);
            n >>= 1;
        }
    }

    /// G has y = 4/5 and an even x.
    function base() internal view returns (Point memory) {
        uint256 y = mulmod(4, power(5, P - 2), P);
        (, uint256 x) = solveX(y, 0);
        return Point(x, y);
    }

    /// The x with the given lowest bit for which (x, y) is on the curve, if there is one.
    function solveX(uint256 y, uint256 sign) internal view returns (bool found, uint256 x) {
        uint256 yy = mulmod(y, y, P);
        uint256 square = mulmod(addmod(yy, P - 1, P), power(addmod(mulmod(d(), yy, P), 1, P), P - 2), P);
        x = power(square, (P + 3) / 8);
        if (mulmod(x, x, P) != square) x = mulmod(x, power(2, (P - 1) / 4), P);
        if (mulmod(x, x, P) != square) return (false, 0);
        if (x & 1 != sign) x = (P - x) % P;
        return (true, x);
    }

    function encode(Point memory point) internal pure returns (bytes32) {
        return reverse(bytes32(point.y | point.x << 255));
    }

    /// Whether Ombre's side accepts this public key: the one correct encoding of a point on the curve that is not the
    /// identity and has no small-order part.
    function isUsable(bytes32 key) internal view returns (bool) {
        uint256 number = uint256(reverse(key));
        uint256 y = number & type(uint256).max >> 1;
        (bool found, uint256 x) = solveX(y, number >> 255);
        if (y >= P || !found || encode(Point(x, y)) != key || (x == 0 && y == 1)) return false;
        Point memory end = multiply(L, Point(x, y));
        return end.x == 0 && end.y == 1;
    }

    function reverse(bytes32 data) internal pure returns (bytes32) {
        bytes memory reversed = new bytes(32);
        for (uint256 i = 0; i < 32; ++i) {
            reversed[i] = data[31 - i];
        }
        return bytes32(reversed);
    }
}
