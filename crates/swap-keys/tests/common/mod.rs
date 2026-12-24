// SPDX-License-Identifier: BSD-3-Clause
//! Helpers for the tests. Not every test file uses all of them.
#![allow(dead_code)]

use curve25519_dalek::scalar::Scalar;
use sha3::{Digest, Keccak256};
use swap_keys::*;

/// L, the order of Ed25519's group, in little-endian bytes.
pub const L: Word = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

/// How many random cases each property is tried on.
pub const CASES: usize = 200;

/// Random values that can be made again: a failed test prints its seed, and SWAP_KEYS_SEED=<seed> repeats it.
pub struct Random {
    seed: Word,
    count: u64,
}

impl Random {
    pub fn new() -> Self {
        let mut seed = [0; 32];
        match std::env::var("SWAP_KEYS_SEED") {
            Ok(text) => seed = word(&text),
            Err(_) => getrandom::fill(&mut seed).unwrap(),
        }
        println!("to repeat: SWAP_KEYS_SEED={}", to_hex(&seed));
        Self { seed, count: 0 }
    }

    pub fn word(&mut self) -> Word {
        self.count += 1;
        Keccak256::new()
            .chain_update(self.seed)
            .chain_update(self.count.to_be_bytes())
            .finalize()
            .into()
    }

    pub fn number(&mut self) -> u128 {
        u128::from_be_bytes(self.word()[..16].try_into().unwrap())
    }

    pub fn scalar(&mut self) -> Scalar {
        Scalar::from_bytes_mod_order(self.word())
    }

    pub fn spend_share(&mut self) -> SpendShare {
        SpendShare::from_bytes(&self.scalar().to_bytes()).unwrap()
    }

    pub fn view_share(&mut self) -> ViewShare {
        ViewShare::from_bytes(&self.scalar().to_bytes()).unwrap()
    }

    pub fn evm_address(&mut self) -> EvmAddress {
        self.word()[..20].try_into().unwrap()
    }

    pub fn deal(&mut self) -> Deal {
        Deal {
            network: Network::Regtest,
            omb_amount: self.number() as u64 | 1,
            omb_confirmations: OMB_CONFIRMATIONS,
            chain_id: ARBITRUM_ONE,
            factory: self.evm_address(),
            asset: self.evm_address(),
            asset_amount: self.number() | 1,
            buyer: self.evm_address(),
            seller: self.evm_address(),
            t1_seconds: T1_SECONDS,
            t2_seconds: T2_SECONDS,
            buyer_nonce: self.word(),
            seller_nonce: self.word(),
        }
    }
}

pub fn bytes<const N: usize>(hex: &str) -> [u8; N] {
    assert_eq!(hex.len(), 2 * N, "wrong length: {hex}");
    core::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
}

pub fn word(hex: &str) -> Word {
    bytes(hex)
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// a + b as 256-bit little-endian numbers. The sum must fit.
pub fn add(a: &Word, b: &Word) -> Word {
    let mut carry = 0;
    let sum = core::array::from_fn(|i| {
        let n = u16::from(a[i]) + u16::from(b[i]) + carry;
        carry = n >> 8;
        n as u8
    });
    assert_eq!(carry, 0, "the sum needs more than 256 bits");
    sum
}
