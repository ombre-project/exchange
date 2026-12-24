// SPDX-License-Identifier: BSD-3-Clause
//! Keccak-256 over 32-byte words. Ombre and the EVM both use this hash, so the protocol needs no other.

use curve25519_dalek::scalar::Scalar;
use sha3::{Digest, Keccak256};

/// 32 bytes, the unit that everything the protocol hashes is made of.
pub type Word = [u8; 32];

pub(crate) fn keccak256(words: &[Word]) -> Word {
    let mut hash = Keccak256::new();
    for word in words {
        hash.update(word);
    }
    hash.finalize().into()
}

/// The hash read as a little-endian number modulo L, the way Ombre's own `hash_to_scalar` reads it.
pub(crate) fn hash_to_scalar(words: &[Word]) -> Scalar {
    Scalar::from_bytes_mod_order(keccak256(words))
}

/// An ASCII name padded with zero bytes to one word, like a `bytes32` constant in Solidity. Each use of the hash
/// starts with its own name, so a hash made for one purpose never fits another.
pub(crate) const fn tag(name: &str) -> Word {
    let name = name.as_bytes();
    assert!(name.len() <= 32, "a tag must fit in one word");
    let mut word = [0; 32];
    let mut i = 0;
    while i < name.len() {
        word[i] = name[i];
        i += 1;
    }
    word
}

/// A number as one big-endian word, like a `uint256` in Solidity.
pub(crate) fn number(n: u128) -> Word {
    let mut word = [0; 32];
    word[16..].copy_from_slice(&n.to_be_bytes());
    word
}
