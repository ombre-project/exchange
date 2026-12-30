// SPDX-License-Identifier: BSD-3-Clause
//! The EVM chain of a swap, with the keys of the user's accounts.
//!
//! Nothing counts that only one source shows. Two of them must agree on the newest block, on the newest final one, on
//! everything about the swap in both, and on whether there are new blocks at all. With three sources, the program works
//! even if one of them fails or lies. Every transaction goes to all sources, so none of them can keep it back.

use crate::abi::{self, Data};
use crate::book::{Book, ETH, amount, balance};
use crate::ethereum::Ethereum;
use crate::source::{Block, Read, Source};
use crate::tx::{Accounts, Transaction};
use core::cmp::Reverse;
use std::collections::BTreeMap;
use swap_engine::*;
use swap_keys::{EvmAddress, Word};

/// A chain that makes no block for so many seconds has stopped.
const SILENCE: u64 = 600;
/// Arbitrum's node itself answers calls to this address. It knows how much gas a transaction pays for Ethereum.
const NODE_INTERFACE: EvmAddress = *b"\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xc8";

/// The EVM chain of a swap, and Ethereum if there is a way into the chain through it.
pub struct EvmNodes {
    profile: ChainProfile,
    sources: Vec<Source>,
    ethereum: Option<Ethereum>,
    accounts: Accounts,
    /// The newest block of each source.
    pulses: BTreeMap<usize, Pulse>,
    /// What each source has shown about each escrow.
    books: BTreeMap<(usize, EvmAddress), Book>,
    problems: Vec<String>,
}

/// The highest block that a source has ever shown.
struct Pulse {
    number: u64,
    /// When this program saw it for the first time.
    since: u64,
    /// Whether it was new then. After a start, nobody can tell that of an old block.
    new: bool,
}

/// One source, with its newest block and its newest final one.
struct Head {
    source: usize,
    latest: Block,
    fixed: Block,
}

/// What the account of this side has at one block.
#[derive(PartialEq)]
struct Account {
    nonce: u64,
    eth: u128,
    asset: u128,
    allowance: u128,
    data_gas: Estimate,
}

/// How much gas a transaction pays for Ethereum. Nodes of different versions may compute it a little differently.
struct Estimate(u64);

impl PartialEq for Estimate {
    fn eq(&self, other: &Self) -> bool {
        self.0.max(other.0) / 2 <= self.0.min(other.0)
    }
}

impl EvmNodes {
    /// Connects to a chain through these sources. There must be two different ones, and three are better.
    pub fn new(profile: ChainProfile, sources: &[&str], accounts: Accounts) -> Result<Self, NoAnswer> {
        let all = sources.iter().map(|url| Source::new(url, profile.chain_id));
        let sources = all.collect::<Result<Vec<_>, _>>()?;
        let mut urls: Vec<&str> = sources.iter().map(Source::url).collect();
        urls.sort_unstable();
        urls.dedup();
        if urls.len() < 2 || urls.len() < sources.len() {
            return Err(NoAnswer("the EVM chain needs two different sources".into()));
        }
        Ok(Self {
            profile,
            sources,
            ethereum: None,
            accounts,
            pulses: BTreeMap::new(),
            books: BTreeMap::new(),
            problems: Vec::new(),
        })
    }

    /// Adds the way through Ethereum: a source for Ethereum, and the account that pays there.
    pub fn through_ethereum(mut self, source: &str, payer: EvmAddress) -> Result<Self, NoAnswer> {
        let inbox = self.profile.inbox;
        let inbox = inbox.ok_or(NoAnswer(format!(
            "{} has no way through Ethereum",
            self.profile.name
        )))?;
        self.ethereum = Some(Ethereum::new(source, payer, inbox)?);
        Ok(self)
    }

    /// The keys of the user's accounts.
    pub fn accounts(&mut self) -> &mut Accounts {
        &mut self.accounts
    }

    /// What failed at the last look, even if there was an answer without it. The user should hear about it.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Whether the chain makes blocks. That, too, must be clear from two sources.
    fn alive(&mut self, heads: &[Head], clock: u64) -> Option<bool> {
        let (mut alive, mut silent) = (0, 0);
        for Head { source, latest, .. } in heads {
            let last = self.pulses.get(source);
            if last.is_none_or(|last| latest.number > last.number) {
                let pulse = Pulse {
                    number: latest.number,
                    since: clock,
                    new: last.is_some() || latest.time.saturating_add(SILENCE) >= clock,
                };
                self.pulses.insert(*source, pulse);
            }
            if let Some(pulse) = self.pulses.get_mut(source) {
                pulse.since = pulse.since.min(clock); // somebody may have set the clock back
                if clock - pulse.since > SILENCE {
                    silent += 1;
                } else if pulse.new {
                    alive += 1;
                }
            }
        }
        if alive > 1 {
            Some(true)
        } else {
            (silent > 1).then_some(false)
        }
    }

    /// The newest block on which two sources agree, together with what both read there.
    fn agree<T: PartialEq>(
        &mut self,
        heads: &[Head],
        head: fn(&Head) -> &Block,
        read: impl Fn(&mut Source, &mut Book, &Block) -> Result<T, NoAnswer>,
        place: &Place<'_>,
    ) -> Result<(Block, T), NoAnswer> {
        let mut heads: Vec<(usize, &Block)> = heads.iter().map(|one| (one.source, head(one))).collect();
        heads.sort_by_key(|(_, block)| Reverse(block.number));
        let escrow = place.escrow.map_or([0; 20], |(escrow, _)| escrow);
        for (_, block) in heads.iter().skip(1) {
            let mut shown = Vec::new();
            for (n, own) in heads.iter().filter(|(_, own)| own.number >= block.number) {
                let source = &mut self.sources[*n];
                let book = self.books.entry((*n, escrow)).or_default();
                let found = source.has(own, block).and_then(|()| read(source, book, block));
                match found {
                    Ok(found) if shown.contains(&found) => return Ok(((*block).clone(), found)),
                    Ok(found) => shown.push(found),
                    Err(error) => self.problems.push(error.0),
                }
            }
            if shown.len() > 1 {
                let error = format!(
                    "the sources for the EVM chain do not agree about block {}",
                    block.number
                );
                self.problems.push(error);
            }
        }
        if heads.len() < 2 {
            self.problems
                .push("the EVM chain needs two sources that answer".into());
        }
        Err(NoAnswer(self.problems.join("; ")))
    }
}

/// Reads what this side's account has, and what its transactions would pay for Ethereum.
fn account(source: &mut Source, place: &Place<'_>, block: &Block) -> Result<Account, NoAnswer> {
    // The estimate is for the largest transaction that the program makes, with bytes that cannot be compressed.
    let random: Vec<u8> = (0..12u8).flat_map(|n| abi::keccak256(&[n])).collect();
    let estimate = Data::new("gasEstimateL1Component(address,bool,bytes)");
    let estimate = estimate.address(&place.factory).number(0u8).last_bytes(&random);
    let mut reads = vec![
        Read::Nonce(place.account),
        Read::Eth(place.account),
        balance(&place.asset, place.account),
        Read::Call(NODE_INTERFACE, estimate),
    ];
    if place.asset != ETH {
        let allowance = Data::new("allowance(address,address)");
        let allowance = allowance.address(&place.account).address(&place.factory);
        reads.push(Read::Call(place.asset, allowance));
    }
    let values = source.read(block, &reads)?;
    let value = |n: usize| amount(values.get(n).and_then(|words| words.first()));
    let small = |n: usize| value(n).try_into().unwrap_or(u64::MAX);
    Ok(Account {
        nonce: small(0),
        eth: value(1),
        asset: value(2),
        allowance: value(4),
        data_gas: Estimate(small(3)), // 0 on a chain without Arbitrum's node
    })
}

impl Evm for EvmNodes {
    fn look(&mut self, place: &Place<'_>) -> Result<EvmView, NoAnswer> {
        self.problems.clear();
        let mut heads = Vec::new();
        for (source, node) in self.sources.iter_mut().enumerate() {
            match node.heads() {
                Ok((latest, fixed)) => heads.push(Head {
                    source,
                    latest,
                    fixed,
                }),
                Err(error) => self.problems.push(error.0),
            }
        }
        let alive = self.alive(&heads, place.clock);
        // The final block comes first, because what it shows stays in the books. After a restart it can take several
        // looks to find all events, and each one goes on where the last one has stopped.
        let last =
            |source: &mut Source, book: &mut Book, block: &Block| book.at_final_block(source, place, block);
        let (fixed_block, fixed) = self.agree(&heads, |head| &head.fixed, last, place)?;
        let newest = |source: &mut Source, book: &mut Book, block: &Block| {
            let snapshot = book.at_new_block(source, place, block)?;
            Ok((snapshot, account(source, place, block)?))
        };
        let (block, (latest, account)) = self.agree(&heads, |head| &head.latest, newest, place)?;
        // A source that is far behind knows only old blocks, and the others agree with it about those.
        let close = heads
            .iter()
            .filter(|head| head.latest.time <= block.time.saturating_add(SILENCE));
        if close.count() < 2 || fixed_block.number > block.number {
            self.problems
                .push("the sources for the EVM chain agree only on old blocks".into());
            return Err(NoAnswer(self.problems.join("; ")));
        }
        let ethereum = self.ethereum.as_mut().and_then(|ethereum| {
            let view = ethereum.look(place.clock);
            view.map_err(|error| self.problems.push(error.0)).ok()
        });
        Ok(EvmView {
            chain_id: self.profile.chain_id,
            latest,
            fixed,
            alive,
            ethereum,
            gas_price: block.gas_price,
            data_gas: account.data_gas.0,
            nonce: account.nonce,
            eth: account.eth,
            asset: account.asset,
            allowance: account.allowance,
        })
    }

    fn sign(&mut self, order: &Order<'_>) -> Result<Signed, NoAnswer> {
        if order.chain_id != self.profile.chain_id {
            return Err(NoAnswer("this transaction belongs on another chain".into()));
        }
        let (terms, escrow) = (order.terms, order.escrow);
        let secret = order.secret.map(|secret| secret.to_evm_word());
        let take = |name: &str| -> Result<_, NoAnswer> {
            let secret = secret
                .as_deref()
                .ok_or(NoAnswer("a claim or refund without its secret".into()))?;
            Ok((escrow, 0, Data::new(name).terms(terms).word(secret)))
        };
        let (to, value, data) = match order.call {
            Call::Approve(amount) => {
                let data = Data::new("approve(address,uint256)")
                    .address(&order.factory)
                    .number(amount);
                (terms.asset, 0, data)
            }
            Call::Open => {
                let (first, last) = order.open_between;
                let data = Data::new("open(Terms,uint256,uint256)")
                    .terms(terms)
                    .number(first)
                    .number(last);
                (
                    order.factory,
                    if terms.asset == ETH { terms.amount } else { 0 },
                    data,
                )
            }
            Call::Ready => (escrow, 0, Data::new("ready(Terms)").terms(terms)),
            Call::Claim => take("claim(Terms,uint256)")?,
            Call::Refund => take("refund(Terms,uint256)")?,
            Call::Payout => (escrow, 0, Data::new("payout(Terms)").terms(terms)),
            Call::PayoutTo(to) => (
                escrow,
                0,
                Data::new("payoutTo(Terms,address)").terms(terms).address(&to),
            ),
            Call::Deposit(_) | Call::Force(_) => {
                return Err(NoAnswer("this transaction belongs on Ethereum".into()));
            }
        };
        let tx = Transaction {
            chain_id: order.chain_id,
            nonce: order.nonce,
            tip: 0, // Arbitrum takes transactions in the order in which they come, and nobody can buy a better place
            max_fee: order.max_fee,
            gas_limit: order.gas_limit,
            to,
            value,
            data: data.end(),
        };
        self.accounts.sign(&order.account, &tx)
    }

    fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        let results: Vec<_> = self.sources.iter_mut().map(|source| source.send(raw)).collect();
        if results.iter().any(Result::is_ok) {
            return Ok(());
        }
        let errors = results.into_iter().filter_map(Result::err).map(|error| error.0);
        Err(NoAnswer(errors.collect::<Vec<_>>().join("; ")))
    }

    fn passage(&mut self, raw: &[u8], deposits: &[Word]) -> Result<Option<Passage>, NoAnswer> {
        self.ethereum
            .as_mut()
            .ok_or(no_ethereum())?
            .passage(raw, deposits)
    }

    fn sign_on_ethereum(&mut self, order: &EthereumOrder<'_>) -> Result<Signed, NoAnswer> {
        let ethereum = self.ethereum.as_ref().ok_or(no_ethereum())?;
        ethereum.sign(order, &self.accounts)
    }

    fn send_to_ethereum(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.ethereum.as_mut().ok_or(no_ethereum())?.send(raw)
    }
}

fn no_ethereum() -> NoAnswer {
    NoAnswer("there is no source for Ethereum".into())
}
