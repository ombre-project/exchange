#!/usr/bin/env python3.15
# /// script
# requires-python = ">=3.15"
# dependencies = []
# ///
# SPDX-License-Identifier: BSD-3-Clause
#
# A second implementation of what crates/swap-keys does, written from docs/protocol.md in plain Python: curve points,
# hashes, deals, proofs and addresses, of the messages of crates/swap-engine, of the transactions that crates/swap-nodes
# signs, and of the offers and the backup of crates/ombre-exchange. It shares no code with the Rust libraries. It is
# slow, and it does not protect secrets, so it is only for tests.
#
# Three implementations check the same file, tests/vectors.txt:
#   - this script computes the values in the file again and compares them;
#   - crates/swap-keys/tests/vectors.rs, crates/swap-engine/tests/document.rs, crates/swap-nodes/tests/transactions.rs
#     and crates/ombre-exchange/src/vectors.rs do the same with the Rust libraries;
#   - the tests in contracts/test do it with the escrow contract, as far as the contract needs them.
# The script also checks the addresses in docs/protocol.md, whose capital letters are a checksum (EIP-55).
#
# Run from the repository folder:
#   python3.15 tests/reference.py             checks tests/vectors.txt and docs/protocol.md, in a few seconds. It leaves
#                                             the one million secrets of the long series to Rust and the contract.
#   python3.15 tests/reference.py --all       checks those, too. This keeps every CPU core busy for minutes.
#   python3.15 tests/reference.py --write     writes tests/vectors.txt again; the result is always the same
import sys

if sys.version_info < (3, 15):
    sys.exit(f"reference.py needs Python 3.15 or newer; this is Python {sys.version.split()[0]}.")
import hashlib, hmac, re, struct
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VECTORS = ROOT / "tests" / "vectors.txt"
PROTOCOL = ROOT / "docs" / "protocol.md"

# ------------------------------------------------------------------ Keccak-256
# The original Keccak padding (0x01). hashlib's sha3_256 is a different hash: it pads with 0x06.
ROUND_CONSTANTS = (
    0x0000000000000001, 0x0000000000008082, 0x800000000000808A, 0x8000000080008000, 0x000000000000808B,
    0x0000000080000001, 0x8000000080008081, 0x8000000000008009, 0x000000000000008A, 0x0000000000000088,
    0x0000000080008009, 0x000000008000000A, 0x000000008000808B, 0x800000000000008B, 0x8000000000008089,
    0x8000000000008003, 0x8000000000008002, 0x8000000000000080, 0x000000000000800A, 0x800000008000000A,
    0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008)
ROTATIONS = ((0, 36, 3, 41, 18), (1, 44, 10, 45, 2), (62, 6, 43, 15, 61), (28, 55, 25, 21, 56), (27, 20, 39, 8, 14))
MASK = 2**64 - 1

def rotate(lane: int, bits: int) -> int:
    return (lane << bits | lane >> (64 - bits)) & MASK

def permute(a: list[list[int]]) -> list[list[int]]:
    for constant in ROUND_CONSTANTS:
        c = [a[x][0] ^ a[x][1] ^ a[x][2] ^ a[x][3] ^ a[x][4] for x in range(5)]
        d = [c[(x + 4) % 5] ^ rotate(c[(x + 1) % 5], 1) for x in range(5)]
        b = [[0] * 5 for _ in range(5)]
        for x in range(5):
            for y in range(5):
                b[y][(2 * x + 3 * y) % 5] = rotate(a[x][y] ^ d[x], ROTATIONS[x][y])
        a = [[b[x][y] ^ (~b[(x + 1) % 5][y] & b[(x + 2) % 5][y] & MASK) for y in range(5)] for x in range(5)]
        a[0][0] ^= constant
    return a

def keccak256(data: bytes) -> bytes:
    rate = 136
    padded = bytearray(data + b"\x01" + bytes(-(len(data) + 1) % rate))
    padded[-1] |= 0x80
    a = [[0] * 5 for _ in range(5)]
    for start in range(0, len(padded), rate):
        for i, lane in enumerate(struct.unpack_from("<17Q", padded, start)):
            a[i % 5][i // 5] ^= lane
        a = permute(a)
    return struct.pack("<4Q", *(a[i][0] for i in range(4)))

# ------------------------------------------------------------------ Ed25519, in plain (x, y) coordinates
P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, -1, P) % P
IDENTITY = (0, 1)

def add(a: tuple[int, int], b: tuple[int, int]) -> tuple[int, int]:
    """x = (x1*y2 + y1*x2) / (1 + k) and y = (y1*y2 + x1*x2) / (1 - k), with one division for both"""
    (x1, y1), (x2, y2) = a, b
    k = D * x1 * x2 * y1 * y2 % P
    inverse = pow(1 - k * k, -1, P)
    return ((x1 * y2 + y1 * x2) * (1 - k) * inverse % P, (y1 * y2 + x1 * x2) * (1 + k) * inverse % P)

def multiply(n: int, point: tuple[int, int]) -> tuple[int, int]:
    result = IDENTITY
    while n:
        if n & 1:
            result = add(result, point)
        point, n = add(point, point), n >> 1
    return result

def negate(point: tuple[int, int]) -> tuple[int, int]:
    return -point[0] % P, point[1]

def encode(point: tuple[int, int]) -> bytes:
    return (point[1] | (point[0] & 1) << 255).to_bytes(32, "little")

def solve_x(y: int, sign: int) -> int | None:
    """The x with the given lowest bit for which (x, y) is on the curve, or None."""
    square = (y * y - 1) * pow(D * y * y + 1, -1, P) % P
    x = pow(square, (P + 3) // 8, P)
    if x * x % P != square:
        x = x * pow(2, (P - 1) // 4, P) % P
    if x * x % P != square:
        return None
    return -x % P if x & 1 != sign else x

def decode(data: bytes) -> tuple[int, int] | None:
    """A usable public key, or None: canonical, on the curve, not the identity, no small-order part."""
    number = int.from_bytes(data, "little")
    y, sign = number & 2**255 - 1, number >> 255
    if y >= P or (x := solve_x(y, sign)) is None or encode((x, y)) != data:
        return None
    return (x, y) if (x, y) != IDENTITY and multiply(L, (x, y)) == IDENTITY else None

BASE = (solve_x(4 * pow(5, -1, P) % P, 0), 4 * pow(5, -1, P) % P)
DOUBLINGS = [BASE]   # 2^i * G
for _ in range(252):
    DOUBLINGS.append(add(DOUBLINGS[-1], DOUBLINGS[-1]))

def public_key(secret: int) -> bytes:
    """The encoding of secret * G"""
    result = IDENTITY
    for i, point in enumerate(DOUBLINGS):
        if secret >> i & 1:
            result = add(result, point)
    return encode(result)

# ------------------------------------------------------------------ Words, deals and proofs (docs/protocol.md)
def word(n: int) -> bytes:
    return n.to_bytes(32, "big")

def tag(name: str) -> bytes:
    return name.encode("ascii").ljust(32, b"\0")

def hash_to_scalar(data: bytes) -> int:
    return int.from_bytes(keccak256(data), "little") % L

NETWORKS = {   # name: number in a deal, hash of block 0, first byte of an address
    "mainnet": (1, "2332d5cb4390d0b05b54181b2ee43784092ec963cb417d5c291df69e68832a26", 7),
    "testnet": (2, "d482cf7fd283590e41da304e6b5c539be31449a59e1c8dcdbf44287eb87f0a1b", 85),
    "stagenet": (3, "2c6413edda8886b2d0ee333c9bd5ea126d29686421a0725edc82299831973044", 109),
    "regtest": (4, "2332d5cb4390d0b05b54181b2ee43784092ec963cb417d5c291df69e68832a26", 7),
}
ROLES = {"buyer": 1, "seller": 2}
DEAL_FIELDS = ("network", "omb_amount", "omb_confirmations", "chain_id", "factory", "asset", "asset_amount", "buyer",
               "seller", "t1_seconds", "t2_seconds", "buyer_nonce", "seller_nonce")

def deal_id(deal: dict[str, str]) -> bytes:
    number, genesis, _ = NETWORKS[deal["network"]]
    words = [tag("Ombre Exchange v1 deal"), word(number), bytes.fromhex(genesis)]
    for field in DEAL_FIELDS[1:]:
        text = deal[field]
        if field in ("factory", "asset", "buyer", "seller"):
            words.append(bytes(12) + bytes.fromhex(text))
        elif field.endswith("nonce"):
            words.append(bytes.fromhex(text))
        else:
            words.append(word(int(text)))
    return keccak256(b"".join(words))

def challenge(role: str, deal: bytes, key: bytes, r: bytes) -> int:
    return hash_to_scalar(tag("Ombre Exchange v1 proof") + word(ROLES[role]) + deal + key + r)

def prove(secret: int, nonce: int, role: str, deal: bytes) -> bytes:
    r = encode(multiply(nonce, BASE))
    z = (nonce + challenge(role, deal, encode(multiply(secret, BASE)), r) * secret) % L
    return r + z.to_bytes(32, "little")

def proof_is_valid(proof: bytes, role: str, deal: bytes, key: bytes) -> bool:
    point, r, z = decode(key), proof[:32], int.from_bytes(proof[32:], "little")
    if point is None or z >= L:
        return False
    expected = add(multiply(z, BASE), negate(multiply(challenge(role, deal, key, r), point)))
    return expected != IDENTITY and encode(expected) == r

def escrow_terms(deal: dict[str, str], buyer_key: bytes, seller_key: bytes) -> bytes:
    """The nine words of an escrow, from the deal and the public shares of both sides"""
    accounts = b"".join(bytes(12) + bytes.fromhex(deal[field]) for field in ("buyer", "seller", "asset"))
    return (accounts + word(int(deal["asset_amount"])) + keccak256(buyer_key) + keccak256(seller_key)
            + word(int(deal["t1_seconds"])) + word(int(deal["t2_seconds"])) + deal_id(deal))

def created(creator: bytes) -> bytes:
    """The address of the first contract that a contract creates (CREATE with nonce 1)"""
    return keccak256(b"\xd6\x94" + creator + b"\x01")[12:]

def created2(creator: bytes, salt: bytes, code: bytes) -> bytes:
    """The address of a contract by EIP-1014 (CREATE2)"""
    return keccak256(b"\xff" + creator + salt + keccak256(code))[12:]

def escrow_address(factory: bytes, terms: bytes) -> bytes:
    code = bytes.fromhex("3d602d80600a3d3981f3363d3d373d3d3d363d73") + created(factory)   # EIP-1167
    return created2(factory, keccak256(terms), code + bytes.fromhex("5af43d82803e903d91602b57fd5bf3"))

def turn(state: str, age: int, t1: int, t2: int) -> str:
    """Who can take the payment of an escrow: the second table in section 5"""
    if state not in ("open", "ready"):
        return "nobody"
    before_t1, before_t2 = age < t1, age < t2
    if not before_t2:
        return "buyer"
    return "buyer" if before_t1 and state == "open" else "seller"

def talk(deal: dict[str, str], secrets: dict[str, int], reserve: tuple[str, str], open_by: int) -> list[bytes]:
    """The four messages with which the buyer takes the seller's offer (section 7)"""
    def long(text: str) -> bytes:
        return len(text).to_bytes(8, "big") + text.encode("ascii")
    messages, identifier = [], deal_id(deal)
    def say(body: bytes) -> None:
        step, before = len(messages) + 1, keccak256(messages[-1]) if messages else bytes(32)
        messages.append(bytes([1, step]) + (identifier if messages else bytes(32)) + before + body)
    def keys(role: str, share: str, view: str, nonce: str) -> bytes:
        return (public_key(secrets[share]) + prove(secrets[share], secrets[nonce], role, identifier)
                + secrets[view].to_bytes(32, "little"))
    say(bytes([ROLES["buyer"]]) + int(deal["omb_amount"]).to_bytes(8, "big") + bytes.fromhex(deal["asset"])
        + int(deal["asset_amount"]).to_bytes(16, "big") + int(deal["omb_confirmations"]).to_bytes(4, "big")
        + bytes.fromhex(deal["buyer"] + deal["buyer_nonce"]))
    say(bytes.fromhex(deal["seller"] + deal["seller_nonce"]) + open_by.to_bytes(8, "big"))
    say(keys("buyer", "a", "v", "buyer nonce"))
    joint = address(deal["network"], public_key((secrets["a"] + secrets["b"]) % L),
                    public_key((secrets["v"] + secrets["w"]) % L))
    say(keys("seller", "b", "w", "seller nonce") + long(joint) + long(reserve[0]) + long(reserve[1]))
    return messages

# ------------------------------------------------------------------ Transactions (EIP-1559), signed with secp256k1
Q = 2**256 - 2**32 - 977
N = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
G = (0x79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798,
     0x483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8)

def times_g(n: int) -> tuple[int, int]:
    """n times the point G of the curve y^2 = x^3 + 7"""
    result, point = None, G
    while n:
        if n & 1:
            if result is None:
                result = point
            else:
                slope = (point[1] - result[1]) * pow(point[0] - result[0], -1, Q)
                x = (slope * slope - result[0] - point[0]) % Q
                result = x, (slope * (result[0] - x) - result[1]) % Q
        slope = 3 * point[0]**2 * pow(2 * point[1], -1, Q)
        x = (slope * slope - 2 * point[0]) % Q
        point, n = (x, (slope * (point[0] - x) - point[1]) % Q), n >> 1
    return result

def account(key: int) -> bytes:
    """The address of an account on every EVM chain"""
    x, y = times_g(key)
    return keccak256(word(x) + word(y))[12:]

def ecdsa(key: int, digest: bytes) -> tuple[int, int, int]:
    """A signature with the nonce of RFC 6979, and with the smaller one of both values for s"""
    def mac(key: bytes, data: bytes) -> bytes:
        return hmac.digest(key, data, hashlib.sha256)
    seed = word(key) + word(int.from_bytes(digest, "big") % N)
    k, v = bytes(32), b"\1" * 32
    for step in (b"\0", b"\1"):
        k = mac(k, v + step + seed)
        v = mac(k, v)
    nonce = int.from_bytes(mac(k, v), "big")
    assert 0 < nonce < N   # RFC 6979 would try again, but that never happens
    x, y = times_g(nonce)
    r, s = x % N, (int.from_bytes(digest, "big") + x * key) * pow(nonce, -1, N) % N
    return (r, N - s, y % 2 ^ 1) if s > N // 2 else (r, s, y % 2)

def rlp(item: int | bytes | list) -> bytes:
    if isinstance(item, int):
        item = item.to_bytes((item.bit_length() + 7) // 8, "big")
    if isinstance(item, bytes) and len(item) == 1 and item[0] < 0x80:
        return item
    kind, body = (0x80, item) if isinstance(item, bytes) else (0xC0, b"".join(map(rlp, item)))
    if len(body) < 56:
        return bytes([kind + len(body)]) + body
    length = len(body).to_bytes((len(body).bit_length() + 7) // 8, "big")
    return bytes([kind + 55 + len(length)]) + length + body

def transaction(key: int, chain_id: int, nonce: int, tip: int, fee: int, gas: int, to: bytes, value: int,
                data: bytes) -> bytes:
    fields = [chain_id, nonce, tip, fee, gas, to, value, data, []]
    r, s, parity = ecdsa(key, keccak256(b"\2" + rlp(fields)))
    return b"\2" + rlp([*fields, parity, r, s])

TERMS = "(address,address,address,uint256,bytes32,bytes32,uint32,uint32,bytes32)"

def call(name: str, deal: dict[str, str], terms: bytes, secrets: tuple[int, int]) -> tuple[bytes, int, bytes]:
    """One transaction of a swap: the contract that it calls, the ETH that it sends along, and the data of the call"""
    def data(function: str, *parameters: bytes) -> bytes:
        return keccak256(function.encode())[:4] + b"".join(parameters)
    name, *details = name.split(":")
    factory, asset = bytes.fromhex(deal["factory"]), bytes.fromhex(deal["asset"])
    escrow, amount = escrow_address(factory, terms), int(deal["asset_amount"])
    match name:
        case "approve":
            return asset, 0, data("approve(address,uint256)", bytes(12) + factory, word(int(details[0])))
        case "open":
            return factory, 0 if any(asset) else amount, data(f"open({TERMS},uint256,uint256)", terms,
                                                              *(word(int(time)) for time in details))
        case "claim" | "refund":
            return escrow, 0, data(f"{name}({TERMS},uint256)", terms, word(secrets[name == "claim"]))
        case "payoutTo":
            return escrow, 0, data(f"payoutTo({TERMS},address)", terms, bytes(12) + bytes.fromhex(details[0]))
        case _:
            return escrow, 0, data(f"{name}({TERMS})", terms)

def through_ethereum(raw: bytes) -> bytes:
    """The call that puts a signed transaction for Arbitrum into the inbox on Ethereum"""
    message = b"\4" + raw
    return (keccak256(b"sendL2Message(bytes)")[:4] + word(32) + word(len(message)) + message
            + bytes(-len(message) % 32))

# ------------------------------------------------------------------ The program: offers, keys and backup
def offers(chain_id: int, *offers: tuple[int, bytes, int, int, int, int]) -> bytes:
    """The list of offers (section 7). An offer is what its maker does (1: buy, 2: sell), the asset, the price of one
    OMB in units of 10^-18, the least and the most OMB, and the confirmations."""
    return b"\1" + chain_id.to_bytes(8, "big") + b"".join(
        bytes([maker]) + asset + price.to_bytes(16, "big") + least.to_bytes(8, "big") + most.to_bytes(8, "big")
        + confirmations.to_bytes(4, "big") for maker, asset, price, least, most, confirmations in offers)

def account_key(spend_key: bytes, number: int) -> bytes:
    return keccak256(tag("Ombre Exchange v1 account") + spend_key + word(number))

def backup_key(spend_key: bytes) -> bytes:
    return keccak256(tag("Ombre Exchange v1 backup") + spend_key)

def chacha20(key: bytes, counter: int, nonce: bytes) -> bytes:
    """One block of the key stream (RFC 8439, section 2.3)"""
    start = [0x61707865, 0x3320646E, 0x79622D32, 0x6B206574, *struct.unpack("<8L", key), counter,
             *struct.unpack("<3L", nonce)]
    state = list(start)
    def mix(a: int, b: int, c: int, d: int) -> None:
        for x, y, z, bits in ((a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)):
            state[x] = (state[x] + state[y]) % 2**32
            changed = state[z] ^ state[x]
            state[z] = (changed << bits | changed >> (32 - bits)) % 2**32
    for _ in range(10):
        for i in range(4):
            mix(i, 4 + i, 8 + i, 12 + i)
        for i in range(4):
            mix(i, 4 + (i + 1) % 4, 8 + (i + 2) % 4, 12 + (i + 3) % 4)
    return struct.pack("<16L", *((a + b) % 2**32 for a, b in zip(state, start)))

def seal(key: bytes, nonce: bytes, text: bytes, bound: bytes) -> bytes:
    """ChaCha20-Poly1305 (RFC 8439, section 2.8): the encrypted text and the tag"""
    stream = b"".join(chacha20(key, 1 + i, nonce) for i in range(len(text) // 64 + 1))
    sealed = bytes(a ^ b for a, b in zip(text, stream))
    once = chacha20(key, 0, nonce)
    r = int.from_bytes(once[:16], "little") & 0x0FFFFFFC0FFFFFFC0FFFFFFC0FFFFFFF
    s = int.from_bytes(once[16:32], "little")
    data = (bound + bytes(-len(bound) % 16) + sealed + bytes(-len(sealed) % 16)
            + len(bound).to_bytes(8, "little") + len(sealed).to_bytes(8, "little"))
    total = 0
    for i in range(0, len(data), 16):
        total = (total + int.from_bytes(data[i:i + 16] + b"\1", "little")) * r % (2**130 - 5)
    return sealed + ((total + s) % 2**128).to_bytes(16, "little")

def journal_entry(swap: int, time: int, kind: str, content: bytes) -> bytes:
    return (swap.to_bytes(4, "big") + time.to_bytes(8, "big") + len(kind).to_bytes(8, "big") + kind.encode("ascii")
            + len(content).to_bytes(8, "big") + content)

def backup(key: bytes, height: int, entries: list[bytes], nonces: list[bytes]) -> bytes:
    """The copy of a journal (section 11)"""
    head = f"Ombre Exchange backup 1, from block {height}\n".encode("ascii")
    records = (nonce + seal(key, nonce, entry, head + number.to_bytes(8, "big"))
               for number, (entry, nonce) in enumerate(zip(entries, nonces, strict=True)))
    return head + b"".join(len(record).to_bytes(4, "big") + record for record in records)

# ------------------------------------------------------------------ Addresses
DIGITS = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
DIGITS_FOR_BYTES = (0, 2, 3, 5, 6, 7, 9, 10, 11)

def base58(data: bytes) -> str:
    text = ""
    for start in range(0, len(data), 8):
        block = data[start:start + 8]
        number, digits = int.from_bytes(block, "big"), ""
        for _ in range(DIGITS_FOR_BYTES[len(block)]):
            number, digit = divmod(number, 58)
            digits = DIGITS[digit] + digits
        text += digits
    return text

def address(network: str, spend_key: bytes, view_key: bytes) -> str:
    data = bytes([NETWORKS[network][2]]) + spend_key + view_key
    return base58(data + keccak256(data)[:4])

# ------------------------------------------------------------------ The vectors
HEADER = """\
# Test vectors for Ombre Exchange. tests/reference.py wrote this file and checks it. The Rust programs and the escrow
# contract check it, too (the tests in all folders of crates and in contracts/test).
# Every secret in it is public: never use one for real money.
#
# One vector per line, fields separated by spaces. Points, proofs and wallet keys are in Ombre's little-endian bytes;
# secrets are uint256 words, big-endian, the way the escrow contract takes them.
#   share <secret> <public key> <commitment>
#   powers <count> <chain>: the secrets 2^k - 1, 2^k and 2^k + 1 for k = 1 to 252, then L - 2^k for k = 0 to 251
#   series <first> <count> <chain>: the secrets Keccak-256("Ombre Exchange series", i) mod L for i = <first>, ...
#   bad-secret <word> <reason>
#   bad-point <public key> <reason>
#   deal <name> <network> <OMB amount> <confirmations> <chain ID> <factory> <asset> <asset amount> <buyer> <seller>
#        <T1> <T2> <buyer nonce> <seller nonce> <deal ID>
#   proof <deal name> <role> <public key> <proof>
#   bad-proof <deal name> <role> <public key> <proof> <reason>
#   joint <buyer secret> <seller secret> <buyer view secret> <seller view secret> <wallet spend key>
#         <wallet view key> <mainnet address> <testnet address> <stagenet address>
#   escrow <deal name> <buyer secret> <seller secret> <factory> <nine words of the terms> <IMPLEMENTATION() of the
#          factory> <address of the escrow>
#   turn <state> <seconds after the opening> <T1> <T2> <whose turn it is>
#   message <number> <bytes>: the talk for the deal `eth`, in which the buyer takes the seller's offer
#   transaction <deal name> <call> <secret key of the account> <its address> <nonce> <highest fee> <gas limit>
#               <hash> <bytes>: for the escrow of this deal. A call can have details: approve:<amount>,
#               open:<first time>:<last time>, payoutTo:<address>. `inbox:<address>` puts the transaction of the line
#               before into this inbox on Ethereum, and offers a tip of a twentieth of the highest fee.
#   offers <chain ID> <bytes>: sell 1 to 40 OMB at 0.05 USDC, and
#          buy 2.5 to 1000 OMB at 0.00001 ETH with 60 confirmations
#   account <secret spend key of the wallet> <number> <secret key of the account> <its address>
#   backup <secret spend key of the wallet> <first block> <the whole file> <entry of the journal> ...
#
# A chain is one hash over the commitments of many secrets. It starts as 0, and each commitment c turns the chain h
# into Keccak-256(h, c).
"""

SERIES = [(0, 1000)] + [(i * 62_500, 62_500) for i in range(16)]   # first and count. The long ones cover one million.

# Test wallets from Ombre's own tests (tests/ombre/commit-3.12b-check.py), which compare them with the real wallet:
# spend key, view key, mainnet address. The first three joint vectors add up to these keys.
OMBRE_WALLETS = (
    ("06275b735fc5f0a161bf7ad8fd329d0d97c7af986438e062f65b343aadd88401",
     "6ac76b122811e1bf0c86b03b0404dde2aba02d34c337faf6f6369c55631a4703",
     "2EsaHd6Ms1GaLQXRMXP3BRG9NfeSLRM9KhrwSqNXpJQ1KfWDpuzn5P8Q7w5hWGAxh3fbVVVWUZRjAJDc8LQbMdHgEEJhRMH"),
    ("79aa866cd168bb19ca02c87f7841593c7ef7789cd063191f3c91d5a17e153f03",
     "0a4559cbed7f7d1ee03ddbb4a13b35be2a06c02ba8202257afa71fa806c59204",
     "2CnXqerUyPCLffSbJFfSVC5nXo28L5tVWUpqDi4DR2sEFmetPGJBT1vi4wgv8Z1zMUDFVyM1fjxtLWbrZWK85uvxVZzqJFE"),
    ("64918950b2ccc42497090c09927648fe184b1bb6d898c47802f6063544c7070a",
     "fef79b7b27448b65c5eeb807269d7d660481f902551c1816c1a21f0017cea307",
     "2KexEMesrjK1132CNH8j9JYorpTtzc5aQcGe5NAWt4Cj6s9znfzo44gWw3BShQpqUXBG5vo5UXLViXQfsgo3KR5fFMPaohD"),
)

def sample(name: str, i: int) -> int:
    """Number i of a fixed, random-looking series from 1 to L - 1."""
    return int.from_bytes(keccak256(f"Ombre Exchange test vector {name} {i}".encode()), "big") % (L - 1) + 1

def chain(secrets) -> str:
    result = bytes(32)
    for secret in secrets:
        result = keccak256(result + keccak256(public_key(secret)))
    return result.hex()

def series(first: int, count: int) -> str:
    name = tag("Ombre Exchange series")
    return f"series {first} {count} " + chain(
        int.from_bytes(keccak256(name + word(i)), "big") % L for i in range(first, first + count))

def long_series() -> list[str]:
    with ProcessPoolExecutor() as pool:
        return list(pool.map(series, *zip(*SERIES[1:])))

def small_order_points() -> list[tuple[int, int]]:
    """The 8 points whose order divides 8, the identity first."""
    y = 2
    while (x := solve_x(y, 0)) is None or multiply(4, multiply(L, (x, y))) == IDENTITY:
        y += 1
    generator = multiply(L, (x, y))
    return [multiply(i, generator) for i in range(8)]

def vector_lines(long_series: list[str]) -> list[str]:
    lines = []

    secrets = {1, 2, 3, L - 2, L - 1}
    secrets |= {2**k + offset for k in (8, 16, 32, 64, 127, 128, 192, 248, 251, 252) for offset in (-1, 0, 1)}
    for secret in sorted(secrets) + [sample("share", i) for i in range(64)]:
        key = public_key(secret)
        lines.append(f"share {word(secret).hex()} {key.hex()} {keccak256(key).hex()}")

    powers = [2**k + offset for k in range(1, 253) for offset in (-1, 0, 1)] + [L - 2**k for k in range(252)]
    lines.append(f"powers {len(powers)} {chain(powers)}")
    lines += [series(*SERIES[0]), *long_series]

    for secret, reason in ((0, "zero"), (L, "L"), (L + 1, "L+1"), (2 * L, "2L"), (2 * L + 1, "2L+1"), (P - 1, "p-1"),
                           (P, "p"), (P + 1, "p+1"), (2**255 - 1, "2^255-1"), (2**255, "2^255"),
                           (2**256 - 1, "2^256-1")):
        lines.append(f"bad-secret {word(secret).hex()} {reason}")

    good = multiply(sample("point", 0), BASE)
    small = small_order_points()
    for i, point in enumerate(small):
        lines.append(f"bad-point {encode(point).hex()} small-order-{i}")
    for i, point in enumerate(small[1:], 1):
        lines.append(f"bad-point {encode(add(good, point)).hex()} good-point-plus-small-order-{i}")
    for y in range(P, 2**255):
        for sign in (0, 1):
            lines.append(f"bad-point {(y | sign << 255).to_bytes(32, 'little').hex()} y-is-p+{y - P}-sign-{sign}")
    for y, name in ((1, "1"), (P - 1, "p-1")):
        lines.append(f"bad-point {(y | 1 << 255).to_bytes(32, 'little').hex()} negative-zero-x-at-y-{name}")
    y = off_curve = 0
    while off_curve < 8:
        y += 1
        if solve_x(y, 0) is None:
            lines.append(f"bad-point {y.to_bytes(32, 'little').hex()} not-on-the-curve")
            off_curve += 1

    def evm(name: str) -> str:
        return keccak256(name.encode())[12:].hex()
    def nonce(name: str) -> str:
        return keccak256(f"nonce {name}".encode()).hex()
    usual = dict(omb_confirmations="20", chain_id="42161", factory=evm("factory"), buyer=evm("buyer"),
                 seller=evm("seller"), t1_seconds="108000", t2_seconds="201600")
    deals = {
        "eth": dict(usual, network="regtest", omb_amount="250000000000", asset="00" * 20,
                    asset_amount="10000000000000000"),
        "usdc": dict(usual, network="mainnet", omb_amount="1000000000001", asset=evm("6 decimals"),
                     asset_amount="1000000"),
        "dai": dict(usual, network="testnet", omb_amount="999999999", asset=evm("18 decimals"),
                    asset_amount="123456789012345678901"),
        "smallest": dict(usual, network="stagenet", omb_amount="1", omb_confirmations="10", chain_id="1",
                         factory="00" * 19 + "01", asset="00" * 20, asset_amount="1", buyer="00" * 19 + "02",
                         seller="00" * 19 + "03", t1_seconds="1", t2_seconds="2"),
        "largest": dict(usual, network="mainnet", omb_amount=str(2**64 - 1), omb_confirmations=str(2**32 - 1),
                        chain_id=str(2**64 - 1), factory="ff" * 20, asset="ff" * 20, asset_amount=str(2**128 - 1),
                        buyer="ff" * 20, seller="ff" * 20, t1_seconds=str(2**32 - 2), t2_seconds=str(2**32 - 1)),
    }
    ids = {}
    for name, deal in deals.items():
        deal |= dict(buyer_nonce=nonce(f"{name} buyer"), seller_nonce=nonce(f"{name} seller"))
        ids[name] = deal_id(deal)
        lines.append(f"deal {name} {' '.join(deal[field] for field in DEAL_FIELDS)} {ids[name].hex()}")

    for i, (name, role) in enumerate((name, role) for name in deals for role in ROLES):
        secret = sample("prover", i)
        key, proof = encode(multiply(secret, BASE)), prove(secret, sample("nonce", i), role, ids[name])
        lines.append(f"proof {name} {role} {key.hex()} {proof.hex()}")
        if i:
            continue
        r, z = proof[:32], int.from_bytes(proof[32:], "little")
        other = encode(multiply(sample("prover", 1), BASE))
        torsion = encode(add(multiply(sample("nonce", 0), BASE), small[4]))
        for bad_name, bad_role, bad_key, bad_proof, reason in (
                (name, "seller", key, proof, "other-role"),
                ("usdc", role, key, proof, "other-deal"),
                (name, role, other, proof, "other-key"),
                (name, role, key, r + (z + L).to_bytes(32, "little"), "z-plus-L"),
                (name, role, key, r + ((z + 1) % L).to_bytes(32, "little"), "z-plus-1"),
                (name, role, key, r + (-z % L).to_bytes(32, "little"), "minus-z"),
                (name, role, key, torsion + proof[32:], "R-plus-small-order"),
                (name, role, key, encode(IDENTITY) + (challenge(role, ids[name], key, encode(IDENTITY)) * secret % L)
                 .to_bytes(32, "little"), "R-is-the-identity"),
                (name, role, key, bytes(64), "zeros")):
            lines.append(f"bad-proof {bad_name} {bad_role} {bad_key.hex()} {bad_proof.hex()} {reason}")

    for i in range(8):
        buyer, buyer_view = sample("buyer", i), sample("buyer view", i)
        if i < len(OMBRE_WALLETS):
            spend, view = (int.from_bytes(bytes.fromhex(key), "little") for key in OMBRE_WALLETS[i][:2])
        else:
            spend, view = (buyer + sample("seller", i)) % L, (buyer_view + sample("seller view", i)) % L
        shares = (buyer, (spend - buyer) % L, buyer_view, (view - buyer_view) % L)
        spend_key, view_key = (encode(multiply(n, BASE)) for n in (spend, view))
        addresses = [address(network, spend_key, view_key) for network in ("mainnet", "testnet", "stagenet")]
        if i < len(OMBRE_WALLETS) and addresses[0] != OMBRE_WALLETS[i][2]:
            sys.exit(f"reference.py is wrong: Ombre's test wallet {i} gives {addresses[0]}")
        lines.append(" ".join(["joint", *(word(share).hex() for share in shares), spend.to_bytes(32, "little").hex(),
                               view.to_bytes(32, "little").hex(), *addresses]))

    for i, (name, deal) in enumerate(deals.items()):
        buyer, seller = sample("escrow buyer", i), sample("escrow seller", i)
        factory, terms = bytes.fromhex(deal["factory"]), escrow_terms(deal, public_key(buyer), public_key(seller))
        lines.append(f"escrow {name} {word(buyer).hex()} {word(seller).hex()} {factory.hex()} {terms.hex()} "
                     f"{created(factory).hex()} {escrow_address(factory, terms).hex()}")

    for t1, t2 in ((108_000, 201_600), (1, 2), (2**32 - 2, 2**32 - 1)):
        ages = sorted({0, 1, t1 - 1, t1, t1 + 1, t2 - 1, t2, t2 + 1, 2**33})
        lines += [f"turn {state} {age} {t1} {t2} {turn(state, age, t1, t2)}"
                  for state in ("open", "ready", "claimed", "refunded") for age in ages]

    secrets = {name: sample(f"talk {name}", 0) for name in ("a", "b", "v", "w", "buyer nonce", "seller nonce")}
    reserve = OMBRE_WALLETS[0][2], "ReserveProofV2" + base58(keccak256(b"no real proof") * 8)
    for number, message in enumerate(talk(deals["eth"], secrets, reserve, 1_800_001_800), 1):
        lines.append(f"message {number} {message.hex()}")

    calls = (f"approve:{2**128 - 1}", "open:1800000000:1800001800", "ready", "claim", "refund", "payout",
             f"payoutTo:{evm('somebody else')}", f"inbox:{evm('inbox')}")
    for i, name in ((0, "eth"), (1, "usdc"), (4, "largest")):
        deal, raw = deals[name], b""
        pair = sample("escrow buyer", i), sample("escrow seller", i)
        terms = escrow_terms(deal, public_key(pair[0]), public_key(pair[1]))
        for step, what in enumerate(calls):
            key = 1 if step == 0 else sample(f"account {name}", step)
            nonce, fee, gas = ((step, 10**9 + step, 2_000_000), (127 + step, 20_000_000, 55 + step),
                               (2**64 - 1 - step, 2**128 - 1, 2**64 - 1))[(0, 1, 4).index(i)]
            if what.startswith("inbox"):
                raw = transaction(key, 1, nonce, fee // 20, fee, gas, bytes.fromhex(evm("inbox")), 0,
                                  through_ethereum(raw))
            else:
                raw = transaction(key, int(deal["chain_id"]), nonce, 0, fee, gas, *call(what, deal, terms, pair))
            lines.append(f"transaction {name} {what} {word(key).hex()} {account(key).hex()} {nonce} {fee} {gas} "
                         f"{keccak256(raw).hex()} {raw.hex()}")

    usdc, omb = bytes.fromhex("75faf114eafb1BDbe2F0316DF893fd58CE46AA4d"), 10**9   # on Arbitrum Sepolia
    listed = offers(421_614, (2, usdc, 5 * 10**16, omb, 40 * omb, 20),
                    (1, bytes(20), 10**13, 5 * omb // 2, 1000 * omb, 60))
    lines.append(f"offers 421614 {listed.hex()}")
    for i, spend_key in enumerate(bytes.fromhex(wallet[0]) for wallet in OMBRE_WALLETS):
        for number in (1, 2, 20):
            key = account_key(spend_key, number)
            lines.append(f"account {spend_key.hex()} {number} {key.hex()} {account(int.from_bytes(key, 'big')).hex()}")
        # One entry without content, some of the usual size, and one with 1 to 3 whole blocks of the cipher
        entries = [journal_entry(1 + n, 1_800_000_000 + n, "entry", keccak256(bytes([n])) * size)
                   for n, size in enumerate((0, 1, 5, 2 * i + 1))]
        nonces = [keccak256(b"nonce" + bytes([i, n]))[:12] for n in range(len(entries))]
        lines.append(" ".join(("backup", spend_key.hex(), str(1000 * i), backup(
            backup_key(spend_key), 1000 * i, entries, nonces).hex(), *(entry.hex() for entry in entries))))
    return lines

# ------------------------------------------------------------------ The checks
def check_self() -> int:
    """Values that everybody can look up, so that both implementations cannot share one mistake."""
    known = (
        (keccak256(b"").hex(), "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"),
        (keccak256(b"abc").hex(), "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45"),
        (keccak256(b"transfer(address,uint256)").hex()[:8], "a9059cbb"),
        (encode(BASE).hex(), "58" + "66" * 31),
        # RFC 8032, section 7.1, test 1: the scalar is the clamped first half of SHA-512 of the seed
        (encode(multiply(0x4FE94D9006F020A5A3C080D96827FFFD3C010AC0F12E7A42CB33284F86837C30, BASE)).hex(),
         "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"),
        # EIP-1014, example 1, and the second contract of an account that is known from Ethereum's early days
        (created2(bytes(20), bytes(32), b"\0").hex(), "4d1a2e2bb4f88f0250f26ffff098b0b30b26bf38"),
        (created(bytes.fromhex("6ac7ea33f8831ea9dcc53393aaa88b25a785dbf0")).hex(),
         "343c43a37d37dff08ae8c4a11544c718abb4fcf8"),
        # The account with the secret key 1, and a well-known signature with the nonce of RFC 6979
        (account(1).hex(), "7e5f4552091a69125d5dfcb7b8c2659029395bdf"),
        ("%064x%064x" % ecdsa(1, hashlib.sha256(b"Satoshi Nakamoto").digest())[:2],
         "934b1ea10a4b3c1757e2b0c017d0b6143ce3c9a7e6a4a49860d7a6ab210ee3d8"
         "2442ce9d2b916064108014783e923ec36b49743e2ffa1c4496f01a512aafd9e5"),
        # RFC 8439, section 2.8.2
        (seal(bytes(range(0x80, 0xA0)), bytes.fromhex("070000004041424344454647"),
              b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, "
              b"sunscreen would be it.", bytes.fromhex("50515253c0c1c2c3c4c5c6c7"))[-16:].hex(),
         "1ae10b594f09e26a7e902ecbd0600691"),
    )
    for got, expected in known:
        if got != expected:
            sys.exit(f"reference.py is wrong: got {got}, expected {expected}")
    if multiply(L, BASE) != IDENTITY or len({encode(point) for point in small_order_points()}) != 8:
        sys.exit("reference.py is wrong: the group orders do not fit")
    return len(known) + 2

def check_vectors(everything: bool) -> int:
    """Compares the file with fresh values, then judges the bad lines and the proofs by the rules, not by the list."""
    if not VECTORS.is_file():
        sys.exit(f"{VECTORS} is missing; --write makes it")
    text = VECTORS.read_text()
    known = [line for line in text.splitlines() if line.startswith("series ")][1:]
    if [line.split()[:3] for line in known] != [["series", str(first), str(count)] for first, count in SERIES[1:]]:
        sys.exit("tests/vectors.txt does not have the long series")
    if text != HEADER + "".join(line + "\n" for line in vector_lines(long_series() if everything else known)):
        sys.exit("tests/vectors.txt differs from what this script computes")
    lines = [line.split() for line in text.splitlines() if not line.startswith("#")]
    if not everything:
        lines = [line for line in lines if " ".join(line) not in known]
    ids = {line[1]: bytes.fromhex(line[-1]) for line in lines if line[0] == "deal"}
    for kind, *fields in lines:
        match kind:
            case "bad-secret":
                wrong = 0 < int(fields[0], 16) < L
            case "bad-point":
                wrong = decode(bytes.fromhex(fields[0])) is not None
            case "proof" | "bad-proof":
                name, role, key, proof = fields[:4]
                valid = proof_is_valid(bytes.fromhex(proof), role, ids[name], bytes.fromhex(key))
                wrong = valid != (kind == "proof")
            case "share":
                wrong = decode(bytes.fromhex(fields[1])) is None
            case _:
                wrong = False
        if wrong:
            sys.exit(f"tests/vectors.txt has a line that breaks its own rule: {kind} {' '.join(fields)}")
    return len(lines)

def check_addresses() -> int:
    """The capital letters of an EVM address are a checksum, so a mistyped address shows up here."""
    found = re.findall(r"0x[0-9a-fA-F]{40}\b", PROTOCOL.read_text())
    for text in found:
        lower = text[2:].lower()
        digest = keccak256(lower.encode()).hex()
        if text[2:] != "".join(c.upper() if int(d, 16) >= 8 else c for c, d in zip(lower, digest)):
            sys.exit(f"docs/protocol.md: {text} has a wrong checksum")
    if not found:
        sys.exit("docs/protocol.md lists no address")
    return len(found)

if __name__ == "__main__":
    if sys.argv[1:] == ["--write"]:
        check_self()
        VECTORS.write_text(HEADER + "".join(line + "\n" for line in vector_lines(long_series())))
        print(f"wrote {VECTORS.relative_to(ROOT)}")
    elif sys.argv[1:] not in ([], ["--all"]):
        sys.exit("usage: python3.15 tests/reference.py [--all | --write]")
    else:
        counts = {"known values": check_self(), "vectors": check_vectors(sys.argv[1:] == ["--all"]),
                  "addresses": check_addresses()}
        print(", ".join(f"{count} {name}" for name, count in counts.items()))
        print(f"PASS {sum(counts.values())} checks")
