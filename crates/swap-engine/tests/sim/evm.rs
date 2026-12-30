// SPDX-License-Identifier: BSD-3-Clause
//! A simulated Arbitrum One: accounts, one token, escrows like those of contracts/src/Escrow.sol, and the ways in which
//! the real chain can disturb a swap. It can stop, ignore an account, undo blocks that are not final, and run its clock
//! ahead. Transactions can be forced in through Ethereum.

use std::collections::{HashMap, HashSet, VecDeque};
use swap_engine::message::message_hash;
use swap_engine::*;
use swap_keys::*;

/// The only token besides ETH.
pub const TOKEN: EvmAddress = [0x70; 20];
pub const FACTORY: EvmAddress = [0xfa; 20];
/// How long it takes until Ethereum lets everybody force a transaction in: 7,200 blocks.
pub const FORCE_AFTER: u64 = 24 * 3600 + 1800;
/// After this time, a sequencer that works takes over what waits in the inbox on Ethereum.
const INBOX_DELAY: u64 = 900;
/// What was taken out of the inbox and is in no block after this time, had no effect.
const NO_EFFECT_AFTER: u64 = 1800;
/// Ethereum's newest final block is this old.
const ETHEREUM_LAG: u64 = 780;
const GAS_USED: u128 = 250_000;
const GWEI: u128 = 1_000_000_000;

#[derive(Clone, Debug, Default)]
pub struct Account {
    /// The issuer of the token lets nothing in or out.
    pub frozen: bool,
    pub eth: u128,
    pub token: u128,
    pub allowance: u128,
    pub nonce: u64,
    pub fees: u128,
}

#[derive(Clone, Debug)]
pub struct Escrow {
    pub terms: EscrowTerms,
    pub state: EscrowState,
    pub opened_at: u64,
    pub balance: u128,
    pub secret: Option<Word>,
    pub paid_out: bool,
    /// The issuer of the token has frozen this escrow.
    pub frozen: bool,
}

impl Escrow {
    /// `_turn()` of the contract, written like there.
    fn turn(&self, time: u64) -> Option<Role> {
        if self.state != EscrowState::Open && self.state != EscrowState::Ready {
            return None;
        }
        let age = time - self.opened_at;
        if age >= self.terms.t2.into() {
            return Some(Role::Buyer);
        }
        if age >= self.terms.t1.into() || self.state == EscrowState::Ready {
            return Some(Role::Seller);
        }
        Some(Role::Buyer)
    }
}

/// A signed transaction. Its raw bytes are its number in the list of all transactions.
#[derive(Clone, Debug)]
pub struct Tx {
    pub account: EvmAddress,
    pub nonce: u64,
    pub call: Call,
    pub terms: EscrowTerms,
    pub open_between: (u64, u64),
    pub secret: Option<Word>,
    pub gas_limit: u64,
    pub max_fee: u128,
    /// What the user wants, and the ETH that goes with it, if this has nothing to do with a swap.
    pub errand: Option<(Errand, u128)>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub accounts: HashMap<EvmAddress, Account>,
    pub escrows: HashMap<EvmAddress, Escrow>,
}

impl State {
    /// Runs a transaction. Gives false if it does not get into a block at all.
    fn run(&mut self, tx: &Tx, time: u64, gas_price: u128, paused: bool) -> bool {
        let eth = tx.terms.asset == [0; 20];
        let value = match &tx.errand {
            Some((_, value)) => *value,
            None if tx.call == Call::Open && eth => tx.terms.amount,
            None => 0,
        };
        let account = self.accounts.entry(tx.account).or_default();
        let payable = u128::from(tx.gas_limit) * tx.max_fee + value <= account.eth;
        if account.nonce != tx.nonce || tx.max_fee < gas_price || !payable {
            return false;
        }
        account.nonce += 1;
        account.eth -= GAS_USED * gas_price;
        account.fees += GAS_USED * gas_price;
        if let Some((errand, value)) = &tx.errand {
            self.do_errand(errand, *value, paused);
            return true;
        }

        let address = tx.terms.escrow(&FACTORY);
        let escrow = self.escrows.get_mut(&address);
        match (tx.call, escrow) {
            (Call::Approve(amount), _) => account.allowance = amount,
            (Call::Open, None) => {
                let in_time = tx.open_between.0 <= time && time <= tx.open_between.1;
                let amount = tx.terms.amount;
                let source = if eth { &mut account.eth } else { &mut account.token };
                let allowed = eth || (account.allowance >= amount && !paused);
                if tx.account == tx.terms.buyer && in_time && allowed && *source >= amount {
                    *source -= amount;
                    if !eth {
                        account.allowance -= amount;
                    }
                    let escrow = Escrow {
                        terms: tx.terms.clone(),
                        state: EscrowState::Open,
                        opened_at: time,
                        balance: amount,
                        secret: None,
                        paid_out: false,
                        frozen: false,
                    };
                    self.escrows.insert(address, escrow);
                }
            }
            (Call::Ready, Some(escrow)) => {
                let before_t1 = time - escrow.opened_at < escrow.terms.t1.into();
                if tx.account == tx.terms.buyer && escrow.state == EscrowState::Open && before_t1 {
                    escrow.state = EscrowState::Ready;
                }
            }
            (Call::Claim | Call::Refund, Some(escrow)) => {
                let (side, key, state) = match tx.call {
                    Call::Claim => (Role::Seller, escrow.terms.seller_key, EscrowState::Claimed),
                    _ => (Role::Buyer, escrow.terms.buyer_key, EscrowState::Refunded),
                };
                let share = tx.secret.and_then(|word| SpendShare::from_evm_word(&word).ok());
                let right = share.is_some_and(|share| share.public().commitment() == key);
                if escrow.turn(time) == Some(side) && right {
                    escrow.state = state;
                    escrow.secret = tx.secret;
                    let winner = if side == Role::Seller {
                        escrow.terms.seller
                    } else {
                        escrow.terms.buyer
                    };
                    self.pay(address, winner, paused);
                }
            }
            (Call::Payout | Call::PayoutTo(_), Some(escrow)) => {
                let winner = match escrow.state {
                    EscrowState::Claimed => Some(escrow.terms.seller),
                    EscrowState::Refunded => Some(escrow.terms.buyer),
                    _ => None,
                };
                match (tx.call, winner) {
                    (Call::Payout, Some(winner)) => self.pay(address, winner, paused),
                    (Call::PayoutTo(to), Some(winner)) if winner == tx.account => {
                        self.pay(address, to, paused)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }

    /// Does what the user wants, if it is possible.
    fn do_errand(&mut self, errand: &Errand, value: u128, paused: bool) {
        let from = self.accounts.get_mut(&errand.account).unwrap();
        let (to, eth, token) = match errand.task {
            Task::SendEth { to, .. } => (to, value, 0),
            Task::SendToken { to, amount, .. } if !paused && !from.frozen => (to, 0, amount),
            Task::Mint { amount, .. } => {
                from.token += amount;
                return;
            }
            _ => return,
        };
        if from.token >= token {
            from.token -= token;
            from.eth -= eth;
            let to = self.accounts.entry(to).or_default();
            to.token += token;
            to.eth += eth;
        }
    }

    fn pay(&mut self, address: EvmAddress, to: EvmAddress, paused: bool) {
        let escrow = self.escrows.get_mut(&address).unwrap();
        let eth = escrow.terms.asset == [0; 20];
        let account = self.accounts.entry(to).or_default();
        if escrow.balance == 0 || (!eth && (paused || escrow.frozen || account.frozen)) {
            return;
        }
        *(if eth { &mut account.eth } else { &mut account.token }) += escrow.balance;
        escrow.balance = 0;
        escrow.paid_out = true;
    }

    fn snapshot(&self, time: u64, place: &Place<'_>) -> Snapshot {
        let found = place
            .escrow
            .and_then(|(address, _)| Some((address, self.escrows.get(&address)?)));
        match found {
            Some((address, escrow)) => Snapshot {
                time,
                state: escrow.state,
                opened_at: escrow.opened_at,
                turn: escrow.turn(time),
                balance: escrow.balance,
                opening: Some((address, escrow.terms.clone())),
                secret: escrow.secret,
                paid_out: escrow.paid_out,
                factory: true,
            },
            None => Snapshot {
                time,
                state: EscrowState::None,
                opened_at: 0,
                turn: None,
                balance: 0,
                opening: None,
                secret: None,
                paid_out: false,
                factory: true,
            },
        }
    }
}

/// A transaction in a block that is not final.
#[derive(Clone, Copy)]
struct Included {
    real_time: u64,
    block_time: u64,
    number: usize,
    gas_price: u128,
    paused: bool,
}

/// The account on Ethereum with which one program pays for all of its swaps.
#[derive(Clone, Copy, Debug)]
pub struct Payer {
    pub nonce: u64,
    pub eth: u128,
}

/// A signed transaction on Ethereum. Its raw bytes are a 1 and its number in the list of all of them.
#[derive(Clone, Copy, Debug)]
struct EthereumTx {
    payer: EvmAddress,
    nonce: u64,
    gas_limit: u64,
    max_fee: u128,
    what: EthereumTask,
}

#[derive(Clone, Copy, Debug)]
enum EthereumTask {
    /// Puts the transaction with this number into the inbox.
    Deposit(usize),
    /// Forces the chain to take it out.
    Force(usize),
    /// Sends this much ETH to somebody.
    Send(u128),
}

/// Something in the inbox on Ethereum.
#[derive(Clone, Copy, Debug)]
struct Message {
    sent: u64,
    number: usize,
    /// The transaction on Ethereum that put it there, if a program with the engine did that.
    by: Option<usize>,
    forced: bool,
    /// When the chain took it over.
    taken: Option<u64>,
}

pub struct EvmChain {
    /// The state after the newest block, and after the newest final one.
    pub latest: State,
    pub fixed: State,
    pub latest_time: u64,
    pub fixed_time: u64,
    /// The transactions in blocks that are not final.
    log: VecDeque<Included>,
    /// The blocks that are not final: the real time and the time of the block.
    blocks: VecDeque<(u64, u64)>,
    pub txs: Vec<Tx>,
    /// The inbox on Ethereum, and everything that was signed for Ethereum.
    inbox: Vec<Message>,
    ethereum_txs: Vec<EthereumTx>,
    pub payers: HashMap<EvmAddress, Payer>,
    /// When each transaction of a payer got into a block there.
    paid_at: HashMap<EvmAddress, Vec<u64>>,
    pub ethereum_price: u128,
    /// Ethereum takes no transaction of these programs into a block.
    pub ethereum_full: bool,
    /// What was sent to a sequencer that has stopped. It runs these as soon as it works again.
    queue: Vec<usize>,
    last_block: u64,
    now: u64,

    /// The sequencer makes no blocks.
    pub stopped: bool,
    /// The sequencer ignores these accounts.
    pub ignored: HashSet<EvmAddress>,
    /// How long it takes until a block is final.
    pub finality: u64,
    /// The sequencer shows blocks, but does not write them to Ethereum. So they never become final.
    pub withholds: bool,
    /// The chain's clock runs ahead of the real time by this much, or behind it.
    pub ahead: i64,
    /// The token cannot be moved.
    pub paused: bool,
    pub gas_price: u128,
    /// The node of this side does not answer.
    pub silent: HashSet<EvmAddress>,
    /// The programs with these accounts do not know the way through Ethereum.
    pub without_ethereum: HashSet<EvmAddress>,
}

impl EvmChain {
    pub fn new(now: u64) -> Self {
        Self {
            latest: State::default(),
            fixed: State::default(),
            latest_time: now,
            fixed_time: now - 900,
            log: VecDeque::new(),
            blocks: VecDeque::new(),
            txs: Vec::new(),
            inbox: Vec::new(),
            ethereum_txs: Vec::new(),
            payers: HashMap::new(),
            paid_at: HashMap::new(),
            ethereum_price: GWEI,
            ethereum_full: false,
            queue: Vec::new(),
            last_block: now,
            now,
            stopped: false,
            ignored: HashSet::new(),
            finality: 900,
            withholds: false,
            ahead: 0,
            paused: false,
            gas_price: 20_000_000,
            silent: HashSet::new(),
            without_ethereum: HashSet::new(),
        }
    }

    pub fn fund(&mut self, account: EvmAddress, eth: u128, token: u128) {
        for state in [&mut self.latest, &mut self.fixed] {
            state.accounts.insert(
                account,
                Account {
                    eth,
                    token,
                    ..Account::default()
                },
            );
        }
    }

    /// Puts a transaction into a block now.
    fn include(&mut self, number: usize, block_time: u64) -> bool {
        let tx = self.txs[number].clone();
        let (gas_price, paused) = (self.gas_price, self.paused);
        let included = self.latest.run(&tx, block_time, gas_price, paused);
        if included {
            self.log.push_back(Included {
                real_time: self.now,
                block_time,
                number,
                gas_price,
                paused,
            });
        }
        included
    }

    pub fn advance(&mut self, now: u64) {
        self.now = now;
        if !self.stopped {
            self.tick();
            for number in std::mem::take(&mut self.queue) {
                self.include(number, self.latest_time);
            }
        }
        // The inbox on Ethereum, in its order. A sequencer that works takes over what is there, and otherwise it must
        // be forced.
        for i in 0..self.inbox.len() {
            let Message {
                sent,
                number,
                forced,
                taken,
                ..
            } = self.inbox[i];
            let willing = !self.stopped && !self.ignored.contains(&self.txs[number].account);
            if taken.is_none() && (forced || (willing && now >= sent + INBOX_DELAY)) {
                self.inbox[i].taken = Some(now);
                self.latest_time = self.latest_time.max(sent);
                self.include(number, self.latest_time);
                if self.blocks.back() != Some(&(now, self.latest_time)) {
                    self.blocks.push_back((now, self.latest_time));
                    self.last_block = now;
                }
            }
        }
        // Whoever does not use the engine forces its own messages in at the first possible moment.
        if let Some(last) = self
            .inbox
            .iter()
            .rposition(|m| m.by.is_none() && now >= m.sent + FORCE_AFTER)
        {
            self.inbox[..=last]
                .iter_mut()
                .for_each(|message| message.forced = true);
        }
        if self.withholds {
            return;
        }
        while self
            .log
            .front()
            .is_some_and(|tx| tx.real_time + self.finality <= now)
        {
            let tx = self.log.pop_front().unwrap();
            self.fixed
                .run(&self.txs[tx.number], tx.block_time, tx.gas_price, tx.paused);
        }
        while self
            .blocks
            .front()
            .is_some_and(|(real, _)| real + self.finality <= now)
        {
            self.fixed_time = self.blocks.pop_front().unwrap().1;
        }
        if self.log.is_empty() {
            self.fixed = self.latest.clone();
        }
    }

    /// The sequencer makes a block now.
    fn tick(&mut self) {
        self.latest_time = self
            .latest_time
            .max(self.now.checked_add_signed(self.ahead).unwrap());
        self.last_block = self.now;
        self.blocks.push_back((self.now, self.latest_time));
    }

    /// Undoes everything that is not final. The time of the next block may be before the last one.
    pub fn undo(&mut self) -> Vec<usize> {
        self.latest = self.fixed.clone();
        self.latest_time = self.fixed_time;
        self.blocks.clear();
        self.log.drain(..).map(|tx| tx.number).collect()
    }

    /// Signs a transaction with the next nonce and runs it at once, whatever the engine would think of it.
    pub fn force(
        &mut self,
        account: EvmAddress,
        call: Call,
        terms: &EscrowTerms,
        secret: Option<Word>,
    ) -> usize {
        let tx = Tx {
            account,
            nonce: self.latest.accounts[&account].nonce,
            call,
            terms: terms.clone(),
            open_between: (0, u64::MAX),
            secret,
            gas_limit: 2_000_000,
            max_fee: self.gas_price,
            errand: None,
        };
        self.txs.push(tx);
        self.send(self.txs.len() - 1);
        self.txs.len() - 1
    }

    pub fn send(&mut self, number: usize) {
        if self.ignored.contains(&self.txs[number].account) {
            return;
        }
        if !self.stopped {
            self.tick();
            self.include(number, self.latest_time);
        } else if !self.queue.contains(&number) {
            self.queue.push(number);
        }
    }

    /// Puts a transaction into the inbox on Ethereum, for somebody who does not use the engine.
    pub fn send_through_ethereum(&mut self, number: usize) {
        if !self.inbox.iter().any(|message| message.number == number) {
            self.inbox.push(Message {
                sent: self.now,
                number,
                by: None,
                forced: false,
                taken: None,
            });
        }
    }

    /// Whether a transaction of this account is in the inbox on Ethereum, and the chain has not taken it over.
    pub fn waits(&self, account: EvmAddress) -> bool {
        self.inbox
            .iter()
            .any(|message| message.taken.is_none() && self.txs[message.number].account == account)
    }

    /// What a transaction of the engine needs on Ethereum now.
    pub fn passage(&self, number: usize, deposits: &[Word]) -> Option<Passage> {
        let own = |message: &&Message| {
            let by = message.by.map(|by| message_hash(&ethereum_raw(by)));
            by.is_some_and(|hash| deposits.contains(&hash))
        };
        let mut own = self.inbox.iter().filter(own);
        let waits = |message: &&Message| message.taken.is_none();
        let force = match own.clone().find(waits) {
            Some(message) if message.forced || self.now < message.sent + FORCE_AFTER => return None,
            Some(_) => true,
            None if own.any(|m| m.taken.is_some_and(|taken| self.now < taken + NO_EFFECT_AFTER)) => {
                return None;
            }
            None => false,
        };
        Some(Passage {
            force,
            to: [0x1b; 20],
            data: (number as u64).to_be_bytes().into(),
        })
    }

    pub fn sign_on_ethereum(&mut self, payer: EvmAddress, order: &EthereumOrder<'_>) -> Vec<u8> {
        let number = u64::from_be_bytes(order.passage.data[..].try_into().unwrap()) as usize;
        self.ethereum_txs.push(EthereumTx {
            payer,
            nonce: order.nonce,
            gas_limit: order.gas_limit,
            max_fee: order.max_fee,
            what: if order.passage.force {
                EthereumTask::Force(number)
            } else {
                EthereumTask::Deposit(number)
            },
        });
        ethereum_raw(self.ethereum_txs.len() - 1)
    }

    /// Signs an errand for one of the two chains.
    pub fn sign_errand(&mut self, order: &ErrandOrder<'_>) -> Vec<u8> {
        let errand = order.errand.clone();
        if errand.on_ethereum {
            self.ethereum_txs.push(EthereumTx {
                payer: errand.account,
                nonce: order.nonce,
                gas_limit: order.gas_limit,
                max_fee: order.max_fee,
                what: EthereumTask::Send(order.eth),
            });
            return ethereum_raw(self.ethereum_txs.len() - 1);
        }
        self.txs.push(Tx {
            account: errand.account,
            nonce: order.nonce,
            call: Call::Errand,
            terms: EscrowTerms {
                buyer: [0; 20],
                seller: [0; 20],
                asset: [0; 20],
                amount: 0,
                buyer_key: [0; 32],
                seller_key: [0; 32],
                t1: 0,
                t2: 0,
                deal_id: [0; 32],
            },
            open_between: (0, 0),
            secret: None,
            gas_limit: order.gas_limit,
            max_fee: order.max_fee,
            errand: Some((errand, order.eth)),
        });
        (self.txs.len() as u64 - 1).to_be_bytes().to_vec()
    }

    pub fn account(&self, account: &EvmAddress, on_ethereum: bool) -> AccountView {
        if on_ethereum {
            let Payer { nonce, eth } = self.payers[account];
            let is_final = |time: &&u64| **time + ETHEREUM_LAG <= self.now;
            let paid_at = self.paid_at.get(account).into_iter().flatten();
            return AccountView {
                nonce,
                final_nonce: paid_at.filter(is_final).count() as u64,
                eth,
                gas_price: self.ethereum_price,
            };
        }
        let [latest, fixed] = [&self.latest, &self.fixed].map(|state| &state.accounts[account]);
        AccountView {
            nonce: latest.nonce,
            final_nonce: fixed.nonce,
            eth: latest.eth,
            gas_price: self.gas_price,
        }
    }

    /// Ethereum takes it into a block at once, unless something is wrong with it.
    pub fn send_to_ethereum(&mut self, raw: &[u8]) {
        assert_eq!((raw[0], raw.len()), (1, 9), "a transaction for Ethereum");
        let by = u64::from_be_bytes(raw[1..].try_into().unwrap()) as usize;
        let tx = self.ethereum_txs[by];
        let payer = self.payers.get_mut(&tx.payer).unwrap();
        let value = if let EthereumTask::Send(eth) = tx.what {
            eth
        } else {
            0
        };
        let payable = u128::from(tx.gas_limit) * tx.max_fee + value <= payer.eth;
        if self.ethereum_full || payer.nonce != tx.nonce || tx.max_fee < self.ethereum_price || !payable {
            return;
        }
        payer.nonce += 1;
        payer.eth -= GAS_USED * self.ethereum_price + value;
        self.paid_at.entry(tx.payer).or_default().push(self.now);
        let (EthereumTask::Deposit(number) | EthereumTask::Force(number)) = tx.what else {
            return;
        };
        let own = |m: &Message| m.by.is_some() && m.number == number;
        if matches!(tx.what, EthereumTask::Force(_)) {
            let last = self
                .inbox
                .iter()
                .rposition(own)
                .expect("there is something to force");
            assert!(self.now >= self.inbox[last].sent + FORCE_AFTER, "too early");
            self.inbox[..=last]
                .iter_mut()
                .for_each(|message| message.forced = true);
            return;
        }
        // Only what had no effect may be paid for again.
        let carried = &self.txs[number];
        let used = self.latest.accounts[&carried.account].nonce > carried.nonce;
        let known = self.inbox.iter().rev().find(|m| own(m));
        let over = known.is_none_or(|m| m.taken.is_some_and(|taken| self.now >= taken + NO_EFFECT_AFTER));
        assert!(
            over && !(used && known.is_some()),
            "paid twice for the same way through Ethereum"
        );
        self.inbox.push(Message {
            sent: self.now,
            number,
            by: Some(by),
            forced: false,
            taken: None,
        });
    }

    /// What a program sees that has watched the chain since the given time.
    pub fn view(&self, place: &Place<'_>, payer: EvmAddress, since: u64) -> EvmView {
        let account = self
            .latest
            .accounts
            .get(&place.account)
            .cloned()
            .unwrap_or_default();
        let escrow = place
            .escrow
            .and_then(|(address, _)| self.latest.escrows.get(&address));
        let frozen = |escrow: &Escrow| escrow.terms.asset != [0; 20] && (self.paused || escrow.frozen);
        EvmView {
            chain_id: ARBITRUM_ONE,
            payable: !escrow.is_some_and(frozen),
            latest: self.latest.snapshot(self.latest_time, place),
            fixed: self.fixed.snapshot(self.fixed_time, place),
            alive: match self.now {
                now if now - self.last_block <= 600 => Some(true),
                now if now - since > 600 => Some(false),
                _ => None,
            },
            ethereum: (!self.without_ethereum.contains(&place.account)).then(|| EthereumView {
                time: self.now - ETHEREUM_LAG,
                gas_price: self.ethereum_price,
                nonce: self.payers[&payer].nonce,
                eth: self.payers[&payer].eth,
            }),
            gas_price: self.gas_price,
            data_gas: 100_000,
            nonce: account.nonce,
            eth: account.eth,
            asset: if place.asset == [0; 20] {
                account.eth
            } else {
                account.token
            },
            allowance: account.allowance,
        }
    }
}

fn ethereum_raw(number: usize) -> Vec<u8> {
    [&[1], &(number as u64).to_be_bytes()[..]].concat()
}
