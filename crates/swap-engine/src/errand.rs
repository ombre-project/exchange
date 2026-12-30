// SPDX-License-Identifier: BSD-3-Clause
//! What the user does with the accounts apart from the swaps, for example sending ETH away.
//!
//! An errand is one transaction. It follows the same order as everything else: decide, save, act. So a program that is
//! stopped in between does not send anything twice.

use crate::chain::Call;
use crate::codec::{BadBytes, Reader, Writer};
use crate::record::{Entry, SignedCall, WrongEntry};
use swap_keys::EvmAddress;

/// Something that the user wants to do with an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Errand {
    /// The account that does it and pays the fee.
    pub account: EvmAddress,
    /// Whether this is on Ethereum, and not on the chain of the swaps.
    pub on_ethereum: bool,
    /// What to do.
    pub task: Task,
}

/// What an errand does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    /// Sends ETH to somebody.
    SendEth {
        /// Who gets it.
        to: EvmAddress,
        /// How much, or `None` for everything that is left after the fee.
        amount: Option<u128>,
    },
    /// Sends a token to somebody.
    SendToken {
        /// The token.
        token: EvmAddress,
        /// Who gets it.
        to: EvmAddress,
        /// How much, in the smallest unit.
        amount: u128,
    },
    /// Puts a contract on the chain, at an address that follows from its code.
    Create {
        /// The code that creates it.
        code: Vec<u8>,
    },
    /// Makes some of a test token, which everybody can do.
    Mint {
        /// The token.
        token: EvmAddress,
        /// How much, in the smallest unit.
        amount: u128,
    },
}

/// Everything that is known about one errand.
pub struct ErrandRecord {
    pub(crate) errand: Errand,
    /// The chain of the swaps, to which the whole journal belongs.
    pub(crate) chain_id: u64,
    pub(crate) gas_limit: u64,
    pub(crate) signed: Vec<SignedCall>,
    pub(crate) worked: Option<bool>,
}

impl ErrandRecord {
    pub(crate) fn new(errand: Errand, chain_id: u64, gas_limit: u64) -> Self {
        Self {
            errand,
            chain_id,
            gas_limit,
            signed: Vec::new(),
            worked: None,
        }
    }

    /// What it is.
    pub fn errand(&self) -> &Errand {
        &self.errand
    }

    /// The transactions that were signed for it. All of them have the same nonce, so at most one can ever run.
    pub fn transactions(&self) -> &[SignedCall] {
        &self.signed
    }

    /// Whether it worked, or `None` if it is still going on.
    pub fn worked(&self) -> Option<bool> {
        self.worked
    }

    /// Takes over one entry that was made at `time`, or refuses it and changes nothing.
    pub(crate) fn apply(&mut self, time: u64, entry: Entry) -> Result<(), WrongEntry> {
        if self.worked.is_some() {
            return Err(WrongEntry("the errand is over"));
        }
        match entry {
            Entry::Signed {
                call: Call::Errand,
                nonce,
                max_fee,
                hash,
                raw,
            } => {
                // Two transactions with different numbers could both run.
                if self.signed.iter().any(|other| other.nonce != nonce) {
                    return Err(WrongEntry("a second transaction for the same errand"));
                }
                self.signed.push(SignedCall {
                    call: Call::Errand,
                    at: time,
                    nonce,
                    max_fee,
                    hash,
                    raw,
                });
            }
            Entry::ErrandDone { worked } => {
                // Without a transaction, the user has cancelled it.
                if worked && self.signed.is_empty() {
                    return Err(WrongEntry("an errand that nobody has done"));
                }
                self.worked = Some(worked);
            }
            _ => return Err(WrongEntry("this is no entry of an errand")),
        }
        Ok(())
    }

    /// Like [`Entry::encode`].
    pub(crate) fn encode(&self) -> (&'static str, Vec<u8>) {
        let Errand {
            account,
            on_ethereum,
            task,
        } = &self.errand;
        let head = Writer::default()
            .u64(self.chain_id)
            .bytes(account)
            .u8((*on_ethereum).into())
            .u64(self.gas_limit);
        let content = match task {
            Task::SendEth { to, amount: None } => head.u8(1).bytes(to),
            Task::SendEth {
                to,
                amount: Some(amount),
            } => head.u8(2).bytes(to).u128(*amount),
            Task::SendToken { token, to, amount } => head.u8(3).bytes(token).bytes(to).u128(*amount),
            Task::Create { code } => head.u8(4).long(code),
            Task::Mint { token, amount } => head.u8(5).bytes(token).u128(*amount),
        };
        ("errand", content.end())
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, BadBytes> {
        let (chain_id, account) = (r.u64()?, r.bytes()?);
        let on_ethereum = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(BadBytes),
        };
        let gas_limit = r.u64()?;
        let task = match r.u8()? {
            1 => Task::SendEth {
                to: r.bytes()?,
                amount: None,
            },
            2 => Task::SendEth {
                to: r.bytes()?,
                amount: Some(r.u128()?),
            },
            3 => Task::SendToken {
                token: r.bytes()?,
                to: r.bytes()?,
                amount: r.u128()?,
            },
            4 => Task::Create {
                code: r.long()?.to_vec(),
            },
            5 => Task::Mint {
                token: r.bytes()?,
                amount: r.u128()?,
            },
            _ => return Err(BadBytes),
        };
        let errand = Errand {
            account,
            on_ethereum,
            task,
        };
        Ok(Self::new(errand, chain_id, gas_limit))
    }
}
