// SPDX-License-Identifier: BSD-3-Clause
//! The four messages with which two programs agree on a swap. Section 7 of `docs/protocol.md` lists their bytes.
//!
//! Every message names the deal and the message before it. So a message fits only one place in one talk, and whoever
//! changes one of them on the way breaks the chain.

use crate::chain::Reserve;
use crate::codec::{BadBytes, Reader, Writer};
use crate::record::{role_code, role_from};
use sha3::{Digest, Keccak256};
use swap_keys::{EvmAddress, Role, Word};

/// The version of the protocol, the first byte of every message.
const VERSION: u8 = 1;
/// The largest message. The proof that the seller has the OMB can be long.
pub const LARGEST_MESSAGE: usize = 256 * 1024;

/// What both sides want to swap, before their addresses and random values make it a deal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trade {
    /// The OMB payment, in units of 0.000000001 OMB.
    pub omb_amount: u64,
    /// The token of the other payment, or all zeros for ETH.
    pub asset: EvmAddress,
    /// The other payment, in the token's smallest unit.
    pub asset_amount: u128,
    /// How many Ombre blocks must follow the block of the OMB payment.
    pub confirmations: u32,
}

/// The keys of one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    /// The public share.
    pub public: Word,
    /// The proof that the sender knows its secret.
    pub proof: [u8; 64],
    /// The view share, in little-endian bytes.
    pub view: Word,
}

/// What a message says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// 1: The taker accepts an offer.
    Take {
        /// What the taker wants to swap.
        trade: Trade,
        /// Which side the taker is.
        role: Role,
        /// The taker's address on the EVM chain.
        account: EvmAddress,
        /// 32 random bytes from the taker.
        nonce: Word,
    },
    /// 2: The maker agrees. Now both sides can compute the deal ID.
    Accept {
        /// The maker's address on the EVM chain.
        account: EvmAddress,
        /// 32 random bytes from the maker.
        nonce: Word,
        /// The escrow must be open by then, in seconds since 1970.
        open_by: u64,
    },
    /// 3: The buyer's keys.
    BuyerKeys(Keys),
    /// 4: The seller's keys, and what they lead to.
    SellerKeys {
        /// The keys.
        keys: Keys,
        /// The joint address, for comparison.
        address: String,
        /// The proof that the seller has the OMB.
        reserve: Reserve,
    },
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// The deal ID, or zeros in the first message.
    pub deal: Word,
    /// The hash of the message before this one, or zeros in the first message.
    pub before: Word,
    /// What it says.
    pub body: Body,
}

impl Message {
    /// The bytes to send.
    pub fn encode(&self) -> Vec<u8> {
        let head = |step| {
            Writer::default()
                .u8(VERSION)
                .u8(step)
                .bytes(&self.deal)
                .bytes(&self.before)
        };
        let keys = |w: Writer, keys: &Keys| w.bytes(&keys.public).bytes(&keys.proof).bytes(&keys.view);
        match &self.body {
            Body::Take {
                trade,
                role,
                account,
                nonce,
            } => head(1)
                .u8(role_code(*role))
                .u64(trade.omb_amount)
                .bytes(&trade.asset)
                .u128(trade.asset_amount)
                .u32(trade.confirmations)
                .bytes(account)
                .bytes(nonce),
            Body::Accept {
                account,
                nonce,
                open_by,
            } => head(2).bytes(account).bytes(nonce).u64(*open_by),
            Body::BuyerKeys(buyer) => keys(head(3), buyer),
            Body::SellerKeys {
                keys: seller,
                address,
                reserve,
            } => keys(head(4), seller)
                .long(address.as_bytes())
                .long(reserve.address.as_bytes())
                .long(reserve.proof.as_bytes()),
        }
        .end()
    }

    /// Reads a message of the other side, or gives `None` if anything in it is not as it should be.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > LARGEST_MESSAGE {
            return None;
        }
        Self::read(Reader::new(bytes)).ok()
    }

    fn read(mut r: Reader<'_>) -> Result<Self, BadBytes> {
        if r.u8()? != VERSION {
            return Err(BadBytes);
        }
        let step = r.u8()?;
        let (deal, before) = (r.bytes()?, r.bytes()?);
        let keys = |r: &mut Reader<'_>| {
            Ok(Keys {
                public: r.bytes()?,
                proof: r.bytes()?,
                view: r.bytes()?,
            })
        };
        let body = match step {
            1 => Body::Take {
                role: role_from(r.u8()?)?,
                trade: Trade {
                    omb_amount: r.u64()?,
                    asset: r.bytes()?,
                    asset_amount: r.u128()?,
                    confirmations: r.u32()?,
                },
                account: r.bytes()?,
                nonce: r.bytes()?,
            },
            2 => Body::Accept {
                account: r.bytes()?,
                nonce: r.bytes()?,
                open_by: r.u64()?,
            },
            3 => Body::BuyerKeys(keys(&mut r)?),
            4 => Body::SellerKeys {
                keys: keys(&mut r)?,
                address: r.text()?,
                reserve: Reserve {
                    address: r.text()?,
                    proof: r.text()?,
                },
            },
            _ => return Err(BadBytes),
        };
        r.end()?;
        Ok(Self { deal, before, body })
    }
}

/// The hash by which the next message names this one.
pub fn message_hash(message: &[u8]) -> Word {
    Keccak256::digest(message).into()
}
