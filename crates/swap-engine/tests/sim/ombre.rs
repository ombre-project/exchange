// SPDX-License-Identifier: BSD-3-Clause
//! A simulated Ombre: blocks, a pool of transactions, two wallets, and joint addresses. Blocks can be slow and can be
//! undone.

use std::collections::{HashMap, HashSet};
use swap_engine::*;
use swap_keys::*;

/// Ombre lets nobody spend a younger output.
const SPENDABLE_AGE: u64 = 10;

/// What the signers of the checkpoints do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signers {
    /// This Ombre has none.
    Nobody,
    /// Every fifth block becomes final as soon as there are five more on top of it.
    AtWork,
    /// Nothing more becomes final.
    Away,
}

/// Something that somebody can spend.
#[derive(Clone, Debug)]
pub struct Coin {
    /// A wallet's name, or a joint address.
    pub owner: String,
    pub amount: u64,
    /// The transaction that made it, or None for coins from the beginning.
    pub from: Option<usize>,
    pub unlock_time: u64,
    pub coinbase: bool,
}

#[derive(Clone, Debug)]
pub struct Tx {
    pub inputs: Vec<usize>,
    pub outputs: Vec<usize>,
    /// Whether it was ever sent.
    pub sent: bool,
    /// The height of its block.
    pub block: Option<u64>,
}

pub struct OmbreChain {
    /// How many blocks there are.
    pub height: u64,
    pub coins: Vec<Coin>,
    pub txs: Vec<Tx>,
    /// The time between two blocks.
    pub block_time: u64,
    last_block: u64,
    pub signers: Signers,
    /// The height of the last block that the signers have made final.
    pub fixed: u64,
    /// The nodes of these wallets do not answer.
    pub silent: HashSet<String>,
    /// These wallets cannot find out what is final.
    pub unsure: HashSet<String>,
    /// How often each wallet has asked for that.
    pub asked: HashMap<String, usize>,
    /// These wallets do not send anything on, but say that they did.
    pub deaf: HashSet<String>,
    /// Happens right after the next answer about what is final or what has arrived.
    pub in_between: Option<fn(&mut OmbreChain)>,
    /// Own addresses of the wallets.
    addresses: HashMap<String, String>,
}

impl OmbreChain {
    pub fn new(now: u64) -> Self {
        Self {
            height: 1000,
            coins: Vec::new(),
            txs: Vec::new(),
            block_time: 60,
            last_block: now,
            signers: Signers::AtWork,
            fixed: 990,
            silent: HashSet::new(),
            unsure: HashSet::new(),
            asked: HashMap::new(),
            deaf: HashSet::new(),
            in_between: None,
            addresses: HashMap::new(),
        }
    }

    pub fn fund(&mut self, wallet: &str, amount: u64) {
        self.coin(wallet, amount, None);
    }

    pub fn coin(&mut self, owner: &str, amount: u64, from: Option<usize>) -> usize {
        self.coins.push(Coin {
            owner: owner.into(),
            amount,
            from,
            unlock_time: 0,
            coinbase: false,
        });
        self.coins.len() - 1
    }

    pub fn advance(&mut self, now: u64) {
        while self.last_block + self.block_time <= now {
            self.last_block += self.block_time;
            self.mine();
        }
    }

    /// Adds a block with everything from the pool that can go into it.
    pub fn mine(&mut self) {
        for number in 0..self.txs.len() {
            let tx = &self.txs[number];
            if tx.sent && tx.block.is_none() && tx.inputs.iter().all(|coin| self.spent_in(*coin).is_none()) {
                self.txs[number].block = Some(self.height);
            }
        }
        self.height += 1;
        if self.signers == Signers::AtWork {
            self.fixed = self.fixed.max((self.height - 6) / 5 * 5);
        }
    }

    /// How many blocks can be undone.
    pub fn open_blocks(&self) -> u64 {
        match self.signers {
            Signers::Nobody => self.height,
            _ => self.height - 1 - self.fixed,
        }
    }

    /// Takes away the newest blocks. What was in them is gone, and not in the pool either.
    pub fn undo(&mut self, blocks: u64) {
        assert!(blocks <= self.open_blocks(), "nobody can undo a final block");
        self.height -= blocks;
        for tx in &mut self.txs {
            if tx.block.is_some_and(|block| block >= self.height) {
                (tx.block, tx.sent) = (None, false);
            }
        }
    }

    /// Somebody with most of the computers rewrites everything that is not final. His own payments are gone, because he
    /// has spent the coins in the new blocks. The transactions of all others wait for a block again.
    pub fn rewrite(&mut self, wallet: &str) {
        let first = self.height - self.open_blocks();
        let own = |tx: &Tx| self.coins[tx.inputs[0]].owner == wallet;
        let again = |tx: &Tx| tx.block.is_some_and(|block| block >= first) && !own(tx);
        let again: Vec<bool> = self.txs.iter().map(again).collect();
        self.undo(self.open_blocks());
        for (tx, again) in self.txs.iter_mut().zip(again) {
            tx.sent |= again;
        }
    }

    /// The transaction in a block that spends this coin.
    fn spent_in(&self, coin: usize) -> Option<usize> {
        self.txs
            .iter()
            .position(|tx| tx.block.is_some() && tx.inputs.contains(&coin))
    }

    /// What the node of this wallet says about the last final block.
    pub fn last_fixed(&mut self, wallet: &str) -> Result<Option<u64>, NoAnswer> {
        *self.asked.entry(wallet.into()).or_default() += 1;
        let fixed = match self.signers {
            _ if self.unsure.contains(wallet) => Err(NoAnswer("nobody confirms the checkpoint".into())),
            Signers::Nobody => Ok(None),
            _ => Ok(Some(self.fixed)),
        };
        self.happen_in_between();
        fixed
    }

    fn happen_in_between(&mut self) {
        if let Some(happen) = self.in_between.take() {
            happen(self);
        }
    }

    /// How many blocks follow the block of a transaction.
    fn blocks_after(&self, tx: usize) -> Option<u64> {
        self.txs[tx].block.map(|block| self.height - 1 - block)
    }

    fn exists(&self, coin: &Coin) -> bool {
        coin.from.is_none_or(|tx| self.txs[tx].block.is_some())
    }

    fn spendable(&self, number: usize) -> bool {
        let coin = &self.coins[number];
        let old_enough = coin
            .from
            .is_none_or(|tx| self.blocks_after(tx) >= Some(SPENDABLE_AGE - 1));
        old_enough
            && coin.unlock_time <= self.height
            && !self
                .txs
                .iter()
                .any(|tx| (tx.sent || tx.block.is_some()) && tx.inputs.contains(&number))
    }

    /// What somebody owns in the end: everything that is in a block and not spent in a block.
    pub fn owned(&self, owner: &str) -> u64 {
        let own = |(number, coin): &(usize, &Coin)| {
            coin.owner == owner && self.exists(coin) && self.spent_in(*number).is_none()
        };
        self.coins
            .iter()
            .enumerate()
            .filter(own)
            .map(|(_, coin)| coin.amount)
            .sum()
    }

    pub fn balance(&self, wallet: &str) -> u64 {
        let coins = (0..self.coins.len()).filter(|coin| self.coins[*coin].owner == wallet);
        coins
            .filter(|coin| self.spendable(*coin))
            .map(|coin| self.coins[coin].amount)
            .sum()
    }

    /// Makes a payment and does not send it. Like the real wallet, it does not remember which coins it has used.
    pub fn pay(&mut self, wallet: &str, to: &str, amount: u64) -> Option<usize> {
        let (mut inputs, mut sum) = (Vec::new(), 0);
        for number in 0..self.coins.len() {
            if sum < amount && self.coins[number].owner == wallet && self.spendable(number) {
                inputs.push(number);
                sum += self.coins[number].amount;
            }
        }
        if sum < amount {
            return None;
        }
        let tx = self.txs.len();
        let outputs = vec![
            self.coin(to, amount, Some(tx)),
            self.coin(wallet, sum - amount, Some(tx)),
        ];
        self.txs.push(Tx {
            inputs,
            outputs,
            sent: false,
            block: None,
        });
        Some(tx)
    }

    pub fn send(&mut self, number: usize) -> Result<Sending, NoAnswer> {
        let other = self.txs[number]
            .inputs
            .iter()
            .filter_map(|coin| self.spent_in(*coin))
            .find(|tx| *tx != number);
        match other {
            Some(other) if self.blocks_after(other) >= Some(SPENDABLE_AGE) => Ok(Sending::Impossible),
            Some(_) => Err(NoAnswer("the coins are spent".into())),
            None => {
                self.txs[number].sent = true;
                Ok(Sending::Sent)
            }
        }
    }

    /// Makes and sends a payment at once, for somebody who does not use the engine.
    pub fn pay_now(&mut self, wallet: &str, to: &str, amount: u64) -> usize {
        let tx = self.pay(wallet, to, amount).expect("enough OMB");
        self.txs[tx].sent = true;
        tx
    }

    /// Somebody has spent the coins of a payment in another transaction, and that one is in the newest block.
    pub fn spend_elsewhere(&mut self, payment: usize) {
        let mut other = self.txs[payment].clone();
        (other.outputs, other.block) = (Vec::new(), Some(self.height - 1));
        self.txs[payment].sent = false;
        self.txs.push(other);
    }

    /// What a wallet shows at a joint address.
    pub fn shown(&mut self, address: &str) -> Vec<Incoming> {
        let incoming = self.incoming(address);
        self.happen_in_between();
        incoming
    }

    pub fn incoming(&self, address: &str) -> Vec<Incoming> {
        let coins = self.coins.iter().filter(|coin| coin.owner == address);
        let visible = coins.filter(|coin| {
            coin.from
                .is_none_or(|tx| self.txs[tx].sent || self.txs[tx].block.is_some())
        });
        let incoming = visible.map(|coin| Incoming {
            amount: coin.amount,
            unlock_time: coin.unlock_time,
            coinbase: coin.coinbase,
            block: coin
                .from
                .map_or(Some(0), |tx| self.txs[tx].block)
                .map(|height| InBlock {
                    height,
                    blocks_after: (self.height - 1 - height) as u32,
                }),
        });
        incoming.collect()
    }

    /// Whoever has the right key takes everything from a joint address. The first one wins.
    pub fn sweep(&mut self, address: &str, spend_key: &Word, view_key: &Word, to: &str) -> Option<usize> {
        assert_eq!(
            address_of(spend_key, view_key),
            address,
            "the key does not open the address"
        );
        let to = self.addresses.get(to).cloned().unwrap_or_else(|| to.to_owned());
        let own = |tx: &Tx| {
            (tx.sent || tx.block.is_some())
                && tx.inputs.iter().any(|coin| self.coins[*coin].owner == address)
                && self.coins[tx.outputs[0]].owner == to
        };
        if let Some(tx) = self.txs.iter().position(own) {
            return (self.blocks_after(tx) >= Some(SPENDABLE_AGE)).then_some(tx);
        }
        let coins = (0..self.coins.len()).filter(|coin| self.coins[*coin].owner == address);
        let inputs: Vec<_> = coins.filter(|coin| self.spendable(*coin)).collect();
        if !inputs.is_empty() {
            let sum = inputs.iter().map(|coin| self.coins[*coin].amount).sum();
            let tx = self.txs.len();
            let outputs = vec![self.coin(&to, sum, Some(tx))];
            self.txs.push(Tx {
                inputs,
                outputs,
                sent: true,
                block: None,
            });
        }
        None
    }

    pub fn new_address(&mut self, wallet: &str) -> String {
        let address = format!("{wallet}-{}", self.addresses.len());
        self.addresses.insert(address.clone(), wallet.into());
        address
    }
}

/// The address that belongs to a pair of secret keys: as if the two sides had the shares k - 1 and 1.
fn address_of(spend_key: &Word, view_key: &Word) -> String {
    let one = |i| u8::from(i == 0);
    let less = |key: &Word| {
        let mut key = *key;
        let first = key.iter().position(|byte| *byte != 0).unwrap();
        key[first] -= 1;
        key[..first].fill(255);
        key
    };
    let spend = [less(spend_key), core::array::from_fn(one)].map(|key| SpendShare::from_bytes(&key).unwrap());
    let view = [less(view_key), core::array::from_fn(one)].map(|key| ViewShare::from_bytes(&key).unwrap());
    let joint = JointAccount::new([&spend[0].public(), &spend[1].public()], [&view[0], &view[1]]).unwrap();
    joint.address(Network::Regtest)
}
