// SPDX-License-Identifier: BSD-3-Clause
//! The Ombre networks, with the values of `src/cryptonote_config.h` in Ombre's source.

use crate::hash::Word;

/// An Ombre network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// The real network.
    Mainnet,
    /// The public test network.
    Testnet,
    /// The rehearsal network.
    Stagenet,
    /// A private chain for tests (`ombred --regtest`). It has mainnet's block 0 and addresses, so only
    /// [`nettype`](Network::nettype) tells the two apart.
    Regtest,
}

impl Network {
    /// The hash of block 0.
    pub const fn genesis(self) -> Word {
        const MAINNET: Word = hex("2332d5cb4390d0b05b54181b2ee43784092ec963cb417d5c291df69e68832a26");
        const TESTNET: Word = hex("d482cf7fd283590e41da304e6b5c539be31449a59e1c8dcdbf44287eb87f0a1b");
        const STAGENET: Word = hex("2c6413edda8886b2d0ee333c9bd5ea126d29686421a0725edc82299831973044");
        match self {
            Self::Mainnet | Self::Regtest => MAINNET,
            Self::Testnet => TESTNET,
            Self::Stagenet => STAGENET,
        }
    }

    /// What `get_info` of an Ombre node calls this network in its `nettype` field.
    pub const fn nettype(self) -> &'static str {
        match self {
            Self::Mainnet => "mainnet",
            Self::Testnet => "testnet",
            Self::Stagenet => "stagenet",
            Self::Regtest => "fakechain",
        }
    }

    /// The first byte of a standard address.
    pub(crate) const fn address_prefix(self) -> u8 {
        match self {
            Self::Mainnet | Self::Regtest => 7,
            Self::Testnet => 85,
            Self::Stagenet => 109,
        }
    }

    /// The network's number inside a deal.
    pub(crate) const fn number(self) -> u128 {
        match self {
            Self::Mainnet => 1,
            Self::Testnet => 2,
            Self::Stagenet => 3,
            Self::Regtest => 4,
        }
    }
}

const fn hex(text: &str) -> Word {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not a hexadecimal digit"),
        }
    }
    let text = text.as_bytes();
    assert!(text.len() == 64, "a hash has 64 hexadecimal digits");
    let mut word = [0; 32];
    let mut i = 0;
    while i < 32 {
        word[i] = digit(text[2 * i]) << 4 | digit(text[2 * i + 1]);
        i += 1;
    }
    word
}
