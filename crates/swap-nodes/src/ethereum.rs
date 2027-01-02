// SPDX-License-Identifier: BSD-3-Clause
//! The way through Ethereum into Arbitrum One. Nobody can close it, but it takes a day.
//!
//! A signed transaction for Arbitrum goes into the inbox on Ethereum. Usually, Arbitrum takes it out within minutes. If
//! it does not do that, everybody can force it to, about 24 hours later. `docs/protocol.md` explains this in section 9.

use crate::abi::{self, Data};
use crate::source::{Block, Read, Source};
use crate::tx::Transaction;
use serde_json::Value;
use std::collections::BTreeMap;
use swap_engine::*;
use swap_keys::{EvmAddress, Word};

/// Ethereum's blocks cannot be this many seconds ahead of a clock that is right.
const CLOCK_TOLERANCE: u64 = 600;
/// What Arbitrum has taken out of the inbox and is in no block after this time, had no effect.
const NO_EFFECT_AFTER: u64 = 1800;
/// The least that a block's maker wants for one unit of gas, in wei.
const LEAST_TIP: u128 = 20_000_000;
/// The first byte of a message in the inbox that is a signed transaction.
const SIGNED_TRANSACTION: u8 = 4;

/// What one unit of gas costs in the next block. That can be an eighth more than in this one.
fn price(block: &Block) -> u128 {
    (block.gas_price / 8 * 9).saturating_add(LEAST_TIP)
}

/// What a block's maker gets for one unit of gas, if the sender allows this much altogether.
pub(crate) fn tip(max_fee: u128) -> u128 {
    max_fee / 20
}

pub(crate) struct Ethereum {
    source: Source,
    /// The account that pays for everything here.
    payer: EvmAddress,
    inbox: Inbox,
    clock: u64,
    /// The transactions whose message Arbitrum has taken out of the inbox, and when this program noticed that.
    taken: BTreeMap<Word, u64>,
}

/// A message in the inbox, as the event `MessageDelivered` shows it.
struct Message {
    /// The hash of the transaction that put it there.
    by: Word,
    index: u64,
    kind: Word,
    /// The block and its time.
    block: u64,
    time: Word,
    base_fee: Word,
    sender: Word,
    data_hash: Word,
}

impl Ethereum {
    pub(crate) fn new(
        proxy: Option<u16>,
        url: &str,
        payer: EvmAddress,
        inbox: Inbox,
    ) -> Result<Self, NoAnswer> {
        Ok(Self {
            source: Source::new(proxy, url, inbox.ethereum)?,
            payer,
            inbox,
            clock: 0,
            taken: BTreeMap::new(),
        })
    }

    pub(crate) fn look(&mut self, clock: u64) -> Result<EthereumView, NoAnswer> {
        self.clock = clock;
        let (latest, fixed) = self.source.heads()?;
        if fixed.time > clock.saturating_add(CLOCK_TOLERANCE) {
            let error = "its last final block is later than the clock of this computer";
            return Err(self.source.error(error));
        }
        let values = self
            .source
            .read(&latest, &[Read::Nonce(self.payer), Read::Eth(self.payer)])?;
        let value = |n: usize| values[n].first().and_then(abi::number).unwrap_or(u128::MAX);
        Ok(EthereumView {
            time: fixed.time,
            gas_price: price(&latest),
            nonce: value(0).try_into().unwrap_or(u64::MAX),
            eth: value(1),
        })
    }

    /// Reads an account for an errand.
    pub(crate) fn account(&mut self, account: &EvmAddress) -> Result<AccountView, NoAnswer> {
        let (latest, fixed) = self.source.heads()?;
        let now = self
            .source
            .read(&latest, &[Read::Nonce(*account), Read::Eth(*account)])?;
        let before = self.source.read(&fixed, &[Read::Nonce(*account)])?;
        let value = |words: &[Word]| words.first().and_then(abi::number).unwrap_or(u128::MAX);
        Ok(AccountView {
            nonce: value(&now[0]).try_into().unwrap_or(u64::MAX),
            final_nonce: value(&before[0]).try_into().unwrap_or(0),
            eth: value(&now[1]),
            gas_price: price(&latest),
        })
    }

    pub(crate) fn source(&mut self) -> &mut Source {
        &mut self.source
    }

    pub(crate) fn passage(&mut self, raw: &[u8], deposits: &[Word]) -> Result<Option<Passage>, NoAnswer> {
        let (latest, _) = self.source.heads()?;
        let receipts = self.source.receipts(deposits)?;
        let messages = receipts
            .iter()
            .zip(deposits)
            .filter_map(|(receipt, by)| self.message(receipt, *by));
        let messages: Vec<Message> = messages.collect();

        let sequencer_inbox = self.inbox.sequencer_inbox;
        let count = Read::Call(sequencer_inbox, Data::new("totalDelayedMessagesRead()"));
        let taken = self.number(&latest, count)?;
        let waiting = messages.iter().filter(|message| message.index >= taken);
        if let Some(message) = waiting.min_by_key(|message| message.index) {
            let deadline = Data::new("forceInclusionDeadline(uint64)").number(message.block);
            let deadline = self.number(&latest, Read::Call(sequencer_inbox, deadline))?;
            if latest.number < deadline {
                return Ok(None);
            }
            // This forces out everything up to this message.
            let name = "forceInclusion(uint256,uint8,uint64[2],uint256,address,bytes32)";
            let data = Data::new(name)
                .number(message.index + 1)
                .word(&message.kind)
                .number(message.block)
                .word(&message.time)
                .word(&message.base_fee)
                .word(&message.sender)
                .word(&message.data_hash)
                .end();
            // Some versions of the contract count the seconds, too, and only the contract itself knows all its rules.
            // So try it first, because a transaction that it refuses costs as much as one that works.
            let works = self
                .source
                .try_call(&latest, &self.payer, &sequencer_inbox, &data)?;
            return Ok(works.map(|_| Passage {
                force: true,
                to: sequencer_inbox,
                data,
            }));
        }
        // Arbitrum has taken all of them. If it did that just now, their transaction will be in a block soon.
        let times = messages
            .iter()
            .map(|message| *self.taken.entry(message.by).or_insert(self.clock));
        let last = times.max();
        if last.is_some_and(|last| self.clock.saturating_sub(last) < NO_EFFECT_AFTER) {
            return Ok(None);
        }
        let message = [&[SIGNED_TRANSACTION], raw].concat();
        Ok(Some(Passage {
            force: false,
            to: self.inbox.inbox,
            data: Data::new("sendL2Message(bytes)").last_bytes(&message).end(),
        }))
    }

    fn number(&mut self, block: &Block, read: Read) -> Result<u64, NoAnswer> {
        let words = self.source.read(block, &[read])?;
        let number = words[0]
            .first()
            .and_then(abi::number)
            .and_then(|number| number.try_into().ok());
        number.ok_or(self.source.error("the contracts of the inbox do not answer"))
    }

    /// The message that a transaction has put into the inbox, if it did that.
    fn message(&self, receipt: &Value, by: Word) -> Option<Message> {
        let signature = "MessageDelivered(uint256,bytes32,address,uint8,address,bytes32,uint256,uint64)";
        let signature = abi::event(signature);
        if abi::quantity(&receipt["status"])? != 1 {
            return None;
        }
        let event = receipt["logs"].as_array()?.iter().find(|event| {
            abi::address_in(&event["address"]) == Some(self.inbox.bridge)
                && abi::word_in(&event["topics"][0]) == Some(signature)
        })?;
        let data = abi::words_in(&event["data"])?;
        let [_, kind, sender, data_hash, base_fee, time] = data[..] else {
            return None;
        };
        Some(Message {
            by,
            index: abi::number(&abi::word_in(&event["topics"][1])?)?
                .try_into()
                .ok()?,
            kind,
            block: abi::small_quantity(&receipt["blockNumber"])?,
            time,
            base_fee,
            sender,
            data_hash,
        })
    }

    /// The account that pays here.
    pub(crate) fn payer(&self) -> EvmAddress {
        self.payer
    }

    pub(crate) fn chain_id(&self) -> u64 {
        self.inbox.ethereum
    }

    pub(crate) fn transaction(&self, order: &EthereumOrder<'_>) -> Transaction {
        Transaction {
            chain_id: self.inbox.ethereum,
            nonce: order.nonce,
            tip: tip(order.max_fee),
            max_fee: order.max_fee,
            gas_limit: order.gas_limit,
            to: order.passage.to,
            value: 0,
            data: order.passage.data.clone(),
        }
    }

    pub(crate) fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.source.send(raw)
    }
}
