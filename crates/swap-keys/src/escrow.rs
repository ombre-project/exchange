// SPDX-License-Identifier: BSD-3-Clause
//! The terms of one escrow, and its address on the EVM chain, which follows from them.

use crate::deal::{Deal, DealError, EvmAddress, address};
use crate::hash::{Word, keccak256, number};
use crate::keys::PublicShare;
use sha3::{Digest, Keccak256};

/// What an escrow is bound to: the nine words of `Terms` in `contracts/src/Terms.sol`, in the same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscrowTerms {
    /// Pays into the escrow and gets any refund.
    pub buyer: EvmAddress,
    /// Gets the payment.
    pub seller: EvmAddress,
    /// The token, or all zeros for ETH.
    pub asset: EvmAddress,
    /// The payment, in the asset's smallest unit.
    pub amount: u128,
    /// The commitment to the buyer's public share.
    pub buyer_key: Word,
    /// The commitment to the seller's public share.
    pub seller_key: Word,
    /// T1, in seconds after the escrow opens.
    pub t1: u32,
    /// T2, in seconds after the escrow opens.
    pub t2: u32,
    /// The identifier of the deal.
    pub deal_id: Word,
}

impl EscrowTerms {
    /// The terms that a deal and the public shares of both sides give.
    pub fn new(deal: &Deal, buyer: &PublicShare, seller: &PublicShare) -> Result<Self, DealError> {
        Ok(Self {
            buyer: deal.buyer,
            seller: deal.seller,
            asset: deal.asset,
            amount: deal.asset_amount,
            buyer_key: buyer.commitment(),
            seller_key: seller.commitment(),
            t1: deal.t1_seconds,
            t2: deal.t2_seconds,
            deal_id: deal.id()?.to_word(),
        })
    }

    /// The address at which `factory` opens the escrow with these terms (CREATE2, EIP-1014). Only that factory can
    /// create a contract there, and only this one.
    pub fn escrow(&self, factory: &EvmAddress) -> EvmAddress {
        // The minimal proxy of EIP-1167: 45 bytes of code that run the code of the factory's IMPLEMENTATION().
        const BEFORE: [u8; 20] =
            *b"\x3d\x60\x2d\x80\x60\x0a\x3d\x39\x81\xf3\x36\x3d\x3d\x37\x3d\x3d\x3d\x36\x3d\x73";
        const AFTER: [u8; 15] = *b"\x5a\xf4\x3d\x82\x80\x3e\x90\x3d\x91\x60\x2b\x57\xfd\x5b\xf3";
        let code = hash(&[&BEFORE, &implementation(factory), &AFTER]);
        let salt = keccak256(&[
            address(&self.buyer),
            address(&self.seller),
            address(&self.asset),
            number(self.amount),
            self.buyer_key,
            self.seller_key,
            number(self.t1.into()),
            number(self.t2.into()),
            self.deal_id,
        ]);
        last_20_bytes(&hash(&[&[0xff], factory, &salt, &code]))
    }
}

/// Where `IMPLEMENTATION()` of a factory is: the first contract that it creates, in its own constructor (CREATE with
/// nonce 1).
pub fn implementation(factory: &EvmAddress) -> EvmAddress {
    last_20_bytes(&hash(&[&[0xd6, 0x94], factory, &[1]]))
}

/// Where the deterministic deployment proxy (<https://github.com/Arachnid/deterministic-deployment-proxy>) puts the
/// contract that this code creates, with the salt 0. So everybody can create the same contract at the same address, on
/// every chain that has the proxy, and nobody can put anything else there.
pub fn deployed(proxy: &EvmAddress, code: &[u8]) -> EvmAddress {
    last_20_bytes(&hash(&[&[0xff], proxy, &[0; 32], &hash(&[code])]))
}

fn hash(parts: &[&[u8]]) -> Word {
    let mut hash = Keccak256::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

fn last_20_bytes(hash: &Word) -> EvmAddress {
    let mut address = [0; 20];
    address.copy_from_slice(&hash[12..]);
    address
}
