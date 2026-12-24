// SPDX-License-Identifier: BSD-3-Clause
//! Standard Ombre addresses: network prefix, spend key, view key and checksum, in CryptoNote's base58.

use crate::hash::Word;
use crate::network::Network;
use sha3::{Digest, Keccak256};

const DIGITS: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
/// How many base58 digits a block of 0 to 8 bytes takes.
const DIGITS_FOR_BYTES: [usize; 9] = [0, 2, 3, 5, 6, 7, 9, 10, 11];

pub(crate) fn encode(network: Network, spend_key: &Word, view_key: &Word) -> String {
    let mut data = Vec::with_capacity(69);
    data.push(network.address_prefix());
    data.extend_from_slice(spend_key);
    data.extend_from_slice(view_key);
    let checksum: Word = Keccak256::digest(&data).into();
    data.extend_from_slice(&checksum[..4]);
    base58(&data)
}

/// CryptoNote's base58 turns every 8 bytes into 11 digits, and the last, shorter block into fewer.
fn base58(data: &[u8]) -> String {
    let mut text = String::new();
    for block in data.chunks(8) {
        let mut number = block.iter().fold(0u64, |n, &byte| n << 8 | u64::from(byte));
        let mut digits = vec![DIGITS[0]; DIGITS_FOR_BYTES[block.len()]];
        for digit in digits.iter_mut().rev() {
            *digit = DIGITS[(number % 58) as usize];
            number /= 58;
        }
        text.extend(digits.into_iter().map(char::from));
    }
    text
}
