// SPDX-License-Identifier: BSD-3-Clause
//! What the two sides agree on before they make keys, and the identifier that ties everything to it.

use crate::hash::{Word, keccak256, number, tag};
use crate::network::Network;
use core::fmt;

/// The chain ID of Arbitrum One, the first chain that swaps use.
pub const ARBITRUM_ONE: u64 = 42_161;
/// How many Ombre blocks must follow the block of the OMB payment before the buyer accepts it.
pub const OMB_CONFIRMATIONS: u32 = 20;
/// T1 on Arbitrum One: 30 hours after the escrow opens.
pub const T1_SECONDS: u32 = 30 * 3600;
/// T2 on Arbitrum One: 56 hours after the escrow opens.
pub const T2_SECONDS: u32 = 56 * 3600;

/// Ombre does not let anyone spend an output before it has this many confirmations.
const SPENDABLE_AGE: u32 = 10;

/// An address on the EVM chain.
pub type EvmAddress = [u8; 20];

/// The two sides of a swap. Either one can be the maker of the offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Pays ETH or a stablecoin and gets OMB.
    Buyer,
    /// Pays OMB and gets ETH or a stablecoin.
    Seller,
}

impl Role {
    pub(crate) fn word(self) -> Word {
        number(match self {
            Self::Buyer => 1,
            Self::Seller => 2,
        })
    }
}

/// The terms of one swap. All amounts are whole numbers of the smallest unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deal {
    /// The Ombre network of the OMB payment.
    pub network: Network,
    /// The OMB payment, in units of 0.000000001 OMB.
    pub omb_amount: u64,
    /// Blocks that must follow the block of the OMB payment.
    pub omb_confirmations: u32,
    /// The EVM chain of the other payment.
    pub chain_id: u64,
    /// The contract that opens the escrow.
    pub factory: EvmAddress,
    /// The token of the other payment, or all zeros for ETH.
    pub asset: EvmAddress,
    /// The other payment, in the token's smallest unit.
    pub asset_amount: u128,
    /// The buyer's address: it pays into the escrow and gets any refund.
    pub buyer: EvmAddress,
    /// The seller's address: it gets the payment.
    pub seller: EvmAddress,
    /// T1, counted from the block that opens the escrow.
    pub t1_seconds: u32,
    /// T2, counted from the block that opens the escrow.
    pub t2_seconds: u32,
    /// 32 random bytes from the buyer.
    pub buyer_nonce: Word,
    /// 32 random bytes from the seller.
    pub seller_nonce: Word,
}

/// Why a deal cannot be used, whatever the two sides agreed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DealError {
    /// One of the two payments is 0.
    Amount,
    /// The OMB would be accepted before Ombre lets anyone spend it.
    Confirmations,
    /// T1 is 0, or T2 is not after T1.
    Timelocks,
    /// The chain ID, the factory, the buyer or the seller is missing.
    Address,
    /// Both sides sent the same nonce, so one of them only copied it.
    Nonce,
}

impl fmt::Display for DealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Amount => "a payment of 0",
            Self::Confirmations => "fewer OMB confirmations than Ombre needs before the OMB can be spent",
            Self::Timelocks => "T1 must be after the opening and T2 after T1",
            Self::Address => "the chain, the factory, the buyer or the seller is missing",
            Self::Nonce => "both sides sent the same nonce",
        })
    }
}

impl std::error::Error for DealError {}

/// The identifier of a valid [`Deal`]: the hash of all its terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DealId(Word);

impl DealId {
    /// The identifier as one word, the form in which the escrow contract stores it.
    pub fn to_word(self) -> Word {
        self.0
    }
}

impl Deal {
    /// Checks the terms and hashes them. Nothing else makes a [`DealId`], so no key is ever tied to a deal that
    /// cannot work.
    pub fn id(&self) -> Result<DealId, DealError> {
        const NO_ADDRESS: EvmAddress = [0; 20];
        if self.omb_amount == 0 || self.asset_amount == 0 {
            return Err(DealError::Amount);
        }
        if self.omb_confirmations < SPENDABLE_AGE {
            return Err(DealError::Confirmations);
        }
        if self.t1_seconds == 0 || self.t2_seconds <= self.t1_seconds {
            return Err(DealError::Timelocks);
        }
        if self.chain_id == 0 || [self.factory, self.buyer, self.seller].contains(&NO_ADDRESS) {
            return Err(DealError::Address);
        }
        if self.buyer_nonce == self.seller_nonce {
            return Err(DealError::Nonce);
        }
        Ok(DealId(keccak256(&[
            tag("Ombre Exchange v1 deal"),
            number(self.network.number()),
            self.network.genesis(),
            number(self.omb_amount.into()),
            number(self.omb_confirmations.into()),
            number(self.chain_id.into()),
            address(&self.factory),
            address(&self.asset),
            number(self.asset_amount),
            address(&self.buyer),
            address(&self.seller),
            number(self.t1_seconds.into()),
            number(self.t2_seconds.into()),
            self.buyer_nonce,
            self.seller_nonce,
        ])))
    }
}

/// An address as one word, padded on the left like Solidity's `abi.encode` does.
pub(crate) fn address(address: &EvmAddress) -> Word {
    let mut word = [0; 32];
    word[12..].copy_from_slice(address);
    word
}
