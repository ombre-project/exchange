// SPDX-License-Identifier: BSD-3-Clause
//! One source for an EVM chain: a node, or somebody who runs one.
//!
//! Everything about a swap is read at one certain block, which is named by its hash. So the values fit together, even
//! if the chain moves on or undoes blocks in the meantime.

use crate::abi::{self, Data, hex};
use crate::rpc::{Failure, Request, Server};
use core::fmt;
use serde_json::{Value, json};
use std::time::Duration;
use swap_engine::NoAnswer;
use swap_keys::{EvmAddress, Word};

const TIMEOUT: Duration = Duration::from_secs(30);
/// A search for events makes no more requests than this at a time.
const REQUESTS: u32 = 50;
/// No chain makes more blocks in a second.
const BLOCKS_PER_SECOND: u64 = 20;

/// The header of a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) number: u64,
    pub(crate) hash: Word,
    pub(crate) time: u64,
    /// The price for one unit of gas in this block.
    pub(crate) gas_price: u128,
}

impl Block {
    fn read(value: &Value) -> Option<Self> {
        // With numbers and times that can exist, no computation can overflow.
        let possible = |value| abi::small_quantity(value).filter(|number| *number < 1 << 48);
        Some(Self {
            number: possible(&value["number"])?,
            hash: abi::word_in(&value["hash"])?,
            time: possible(&value["timestamp"])?,
            gas_price: abi::quantity(&value["baseFeePerGas"])?,
        })
    }

    /// Names this block, and no other one with the same number (EIP-1898).
    fn exactly(&self) -> Value {
        json!({"blockHash": hex(&self.hash), "requireCanonical": true})
    }
}

/// An event of a contract.
pub(crate) struct Event {
    /// The number of its block.
    pub(crate) block: u64,
    pub(crate) topics: Vec<Word>,
    pub(crate) data: Vec<Word>,
}

/// Something to read at a block.
pub(crate) enum Read {
    /// What a function of a contract gives back.
    Call(EvmAddress, Data),
    /// The ETH of an account.
    Eth(EvmAddress),
    /// How many transactions an account has made.
    Nonce(EvmAddress),
    /// Whether there is a contract: one word if there is one, and nothing otherwise.
    Contract(EvmAddress),
}

pub(crate) struct Source {
    server: Server,
    chain_id: u64,
    /// How many blocks one request for events may cover. It goes down when the source refuses more.
    span: u64,
}

impl Source {
    pub(crate) fn new(proxy: Option<u16>, url: &str, chain_id: u64) -> Result<Self, NoAnswer> {
        Ok(Self {
            server: Server::through(proxy, url, "", None, TIMEOUT)?,
            chain_id,
            span: u64::MAX,
        })
    }

    pub(crate) fn name(&self) -> &str {
        self.server.name()
    }

    pub(crate) fn error(&self, what: impl fmt::Display) -> NoAnswer {
        NoAnswer(format!("{}: {what}", self.name()))
    }

    /// The newest block and the newest final one, if the source belongs to the right chain.
    pub(crate) fn heads(&mut self) -> Result<(Block, Block), NoAnswer> {
        let answers = self.server.batch(&[
            ("eth_chainId", json!([])),
            ("eth_getBlockByNumber", json!(["latest", false])),
            ("eth_getBlockByNumber", json!(["finalized", false])),
        ])?;
        let chain_id = abi::small_quantity(&answers[0]);
        if chain_id != Some(self.chain_id) {
            return Err(self.error(format!("this is chain {}, not {}", answers[0], self.chain_id)));
        }
        let (latest, fixed) = (Block::read(&answers[1]), Block::read(&answers[2]));
        latest
            .zip(fixed)
            .ok_or(self.error("no newest block, or no final one"))
    }

    /// Checks that a block belongs to the chain that ends with the block `newest` of this source.
    pub(crate) fn has(&mut self, newest: &Block, block: &Block) -> Result<(), NoAnswer> {
        if newest == block || self.blocks(&[block.number])?[0] == *block {
            Ok(())
        } else {
            Err(self.error(format!("block {} is another one here", block.number)))
        }
    }

    fn blocks(&mut self, numbers: &[u64]) -> Result<Vec<Block>, NoAnswer> {
        let request = |number| ("eth_getBlockByNumber", json!([format!("{number:#x}"), false]));
        let requests: Vec<Request<'_>> = numbers.iter().map(request).collect();
        let answers = self.server.batch(&requests)?;
        let blocks = answers.iter().zip(numbers).map(|(answer, number)| {
            let block = Block::read(answer).filter(|block| block.number == *number);
            block.ok_or(self.error(format!("no block {number}")))
        });
        blocks.collect()
    }

    /// Reads several things at one block. Everything comes back as words, and as nothing at all from an address without
    /// a contract.
    pub(crate) fn read(&mut self, block: &Block, what: &[Read]) -> Result<Vec<Vec<Word>>, NoAnswer> {
        let requests = what.iter().map(|read| match read {
            Read::Call(to, data) => {
                let call = json!({"to": hex(to), "data": data.hex()});
                ("eth_call", json!([call, block.exactly()]))
            }
            Read::Eth(account) => ("eth_getBalance", json!([hex(account), block.exactly()])),
            Read::Nonce(account) => ("eth_getTransactionCount", json!([hex(account), block.exactly()])),
            Read::Contract(address) => ("eth_getCode", json!([hex(address), block.exactly()])),
        });
        let requests: Vec<Request<'_>> = requests.collect();
        let answers = self.server.batch(&requests)?;
        let words = answers.iter().zip(what).map(|(answer, read)| {
            let words = match read {
                Read::Call(..) => abi::words_in(answer),
                Read::Contract(_) => match answer.as_str() {
                    Some("0x") => Some(Vec::new()),
                    Some(code) if code.starts_with("0x") => Some(vec![[0; 32]]),
                    _ => None,
                },
                _ => abi::quantity(answer).map(|number| vec![abi::word_of(number)]),
            };
            words.ok_or(self.error("an answer that cannot be read"))
        });
        words.collect()
    }

    /// Tries what a transaction of `from` would do after this block. `None`: the contract would refuse it.
    pub(crate) fn try_call(
        &mut self,
        block: &Block,
        from: &EvmAddress,
        to: &EvmAddress,
        data: &[u8],
    ) -> Result<Option<Vec<Word>>, NoAnswer> {
        let call = json!({"from": hex(from), "to": hex(to), "data": hex(data)});
        match self.server.call("eth_call", json!([call, block.exactly()])) {
            Ok(answer) => {
                let words = abi::words_in(&answer);
                words.map(Some).ok_or(self.error("an answer that cannot be read"))
            }
            // Most nodes have the number 3 for that, and all of them say it with this word.
            Err(Failure::Refused { code, message, .. })
                if code == 3 || message.to_lowercase().contains("revert") =>
            {
                Ok(None)
            }
            Err(failure) => Err(failure.into()),
        }
    }

    /// The events of a contract with these topics, from the block `from` to the block `to`. If that takes too many
    /// requests, it stops earlier. Also gives the last block that was searched.
    pub(crate) fn events(
        &mut self,
        contract: &EvmAddress,
        topics: &Value,
        from: u64,
        to: u64,
    ) -> Result<(Vec<Event>, u64), NoAnswer> {
        let (mut found, mut next) = (Vec::new(), from);
        self.span = self.span.saturating_mul(2); // it may have refused for another reason the last time
        for _ in 0..REQUESTS {
            let last = to.min(next.saturating_add(self.span - 1));
            let filter = json!([{
                "address": hex(contract),
                "topics": topics,
                "fromBlock": format!("{next:#x}"),
                "toBlock": format!("{last:#x}"),
            }]);
            let events = match self.server.call("eth_getLogs", filter) {
                Ok(events) => events,
                // Too many blocks for this source.
                Err(Failure::Refused { .. }) if last > next => {
                    self.span = (last - next).div_ceil(2);
                    continue;
                }
                Err(failure) => return Err(failure.into()),
            };
            for event in events.as_array().ok_or(self.error("no list of events"))? {
                let topics = event["topics"]
                    .as_array()
                    .ok_or(self.error("an event without topics"))?;
                let topics: Option<Vec<Word>> = topics.iter().map(abi::word_in).collect();
                let own = abi::address_in(&event["address"]) == Some(*contract);
                let block = abi::small_quantity(&event["blockNumber"]);
                let block = block.filter(|block| own && (next..=last).contains(block));
                let (Some(block), Some(topics), Some(data)) = (block, topics, abi::words_in(&event["data"]))
                else {
                    return Err(self.error("an event that cannot be read"));
                };
                found.push(Event { block, topics, data });
            }
            if last == to {
                return Ok((found, to));
            }
            next = last + 1;
        }
        Ok((found, next.saturating_sub(1)))
    }

    /// The numbers of the first and of the last block with this time. From block to block, the time never goes down.
    pub(crate) fn blocks_at(&mut self, time: u64, newest: &Block) -> Result<(u64, u64), NoAnswer> {
        let far = newest.time.saturating_sub(time).saturating_mul(BLOCKS_PER_SECOND);
        let mut begin = newest.number.saturating_sub(far).saturating_sub(100);
        if begin > 0 && self.blocks(&[begin])?[0].time >= time {
            begin = 0;
        }
        let first = self.first_block(begin, newest, |later| later >= time)?;
        let next = self.first_block(first, newest, |later| later > time)?;
        if next == first {
            return Err(self.error(format!("no block has the time {time}")));
        }
        Ok((first, next - 1))
    }

    /// The first block from `begin` on whose time fits. The one after the newest block, if there is none.
    fn first_block(
        &mut self,
        mut begin: u64,
        newest: &Block,
        fits: impl Fn(u64) -> bool,
    ) -> Result<u64, NoAnswer> {
        if !fits(newest.time) {
            return Ok(newest.number + 1);
        }
        // The one that we look for is from `begin` to `end`.
        let mut end = newest.number;
        while begin < end {
            let sixteen = (begin..end).step_by((end - begin).div_ceil(16) as usize);
            for block in self.blocks(&sixteen.collect::<Vec<_>>())? {
                if fits(block.time) {
                    end = block.number;
                    break;
                }
                begin = block.number + 1;
            }
        }
        Ok(end)
    }

    /// Sends a signed transaction. If the source knows it, or knows that it is too late for it, that is no error.
    pub(crate) fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        const KNOWN: [&str; 4] = [
            "already known",
            "already imported",
            "known transaction",
            "nonce too low",
        ];
        match self.server.call("eth_sendRawTransaction", json!([hex(raw)])) {
            Err(Failure::Refused { message, .. })
                if KNOWN.iter().any(|known| message.to_lowercase().contains(known)) =>
            {
                Ok(())
            }
            other => Ok(other.map(drop)?),
        }
    }

    /// How much gas a transaction would take now. An error can also say that the contract would refuse it.
    pub(crate) fn estimate(
        &mut self,
        from: &EvmAddress,
        to: &EvmAddress,
        value: u128,
        data: &[u8],
    ) -> Result<u64, NoAnswer> {
        let transaction = json!({
            "from": hex(from), "to": hex(to), "value": format!("{value:#x}"), "data": hex(data),
        });
        let gas = self.server.call("eth_estimateGas", json!([transaction]))?;
        abi::small_quantity(&gas).ok_or(self.error("no amount of gas"))
    }

    /// The receipts of these transactions, or null for each one that is in no block.
    pub(crate) fn receipts(&mut self, hashes: &[Word]) -> Result<Vec<Value>, NoAnswer> {
        let requests = hashes
            .iter()
            .map(|hash| ("eth_getTransactionReceipt", json!([hex(hash)])));
        Ok(self.server.batch(&requests.collect::<Vec<_>>())?)
    }
}

#[cfg(test)]
mod tests;
