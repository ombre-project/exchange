// SPDX-License-Identifier: BSD-3-Clause
//! A small world for the tests: two chains, a clock, programs that can be killed at any moment, and cheaters.
//!
//! The keys, the messages, the escrow addresses and the joint addresses are real. Only the networks are simulated.
#![allow(dead_code)] // every test file uses another part of this

pub mod evm;
pub mod ombre;

use evm::{EvmChain, FACTORY, Payer, TOKEN};
use ombre::OmbreChain;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use swap_engine::message::{Body, Keys, Message, message_hash};
use swap_engine::*;
use swap_keys::*;

pub const HOUR: u64 = 3600;
pub const START: u64 = 1_800_000_000;
pub const ETH: EvmAddress = [0; 20];
pub const BUYER: EvmAddress = [0xb0; 20];
pub const SELLER: EvmAddress = [0x5e; 20];
pub const ONE_ETH: u128 = 1_000_000_000_000_000_000;

pub const OMB: u64 = 250_000_000_000;
pub const PRICE: u128 = 40_000_000;

/// Arbitrum One with a factory, and with Ombre's private test network.
pub const PROFILE: ChainProfile = ChainProfile {
    network: Network::Regtest,
    factory: Some(FACTORY),
    assets: &[
        Asset {
            name: "ETH",
            address: ETH,
            decimals: 18,
            approve_from_zero: false,
            for_tests: false,
        },
        Asset {
            name: "Test",
            address: TOKEN,
            decimals: 6,
            approve_from_zero: true,
            for_tests: true,
        },
    ],
    ..ChainProfile::ARBITRUM_ONE
};

pub fn limits() -> Limits {
    Limits {
        omb_per_swap: 10 * OMB,
        swaps: 3,
        confirmations: vec![(0, 20)],
    }
}

pub fn trade(asset: EvmAddress) -> Trade {
    Trade {
        omb_amount: OMB,
        asset,
        asset_amount: PRICE,
        confirmations: 20,
    }
}

/// The least ETH for the fees with which a swap can begin: the full gas limits at five times the price. Each limit
/// contains five times the 100,000 gas that this chain adds for Ethereum.
pub fn least_fees(role: Role, asset: EvmAddress) -> u128 {
    let (gas, calls) = match role {
        Role::Buyer if asset == ETH => (5_800_000, 4),
        Role::Buyer => (6_400_000, 6),
        Role::Seller => (3_500_000, 2),
    };
    (gas + calls * 500_000) * 20_000_000 * 5
}

pub struct World {
    pub time: u64,
    /// The heights of Ombre at which two programs have talked.
    pub talks: Vec<u64>,
    pub evm: EvmChain,
    pub ombre: OmbreChain,
}

pub type Shared = Rc<RefCell<World>>;

impl World {
    pub fn new() -> Shared {
        let mut world = Self {
            time: START,
            talks: Vec::new(),
            evm: EvmChain::new(START),
            ombre: OmbreChain::new(START),
        };
        world.talks.push(world.ombre.height);
        for (account, wallet) in [(BUYER, "buyer"), (SELLER, "seller")] {
            world.evm.fund(account, ONE_ETH, 10 * PRICE);
            let eth = ONE_ETH / 10;
            world.evm.payers.insert(payer(wallet), Payer { nonce: 0, eth });
            world.ombre.fund(wallet, 20 * OMB);
            world.ombre.fund(wallet, 20 * OMB);
        }
        Rc::new(RefCell::new(world))
    }

    pub fn advance(&mut self, time: u64) {
        self.time = time;
        self.evm.advance(time);
        self.ombre.advance(time);
    }

    /// What an account has won or lost of an asset since the beginning, without the fees.
    pub fn asset_change(&self, account: EvmAddress, asset: EvmAddress) -> i128 {
        let now = &self.evm.latest.accounts[&account];
        if asset == ETH {
            (now.eth + now.fees) as i128 - ONE_ETH as i128
        } else {
            now.token as i128 - 10 * PRICE as i128
        }
    }

    /// What a wallet has won or lost since the beginning.
    pub fn omb_change(&self, wallet: &str) -> i128 {
        i128::from(self.ombre.owned(wallet)) - i128::from(40 * OMB)
    }
}

/// Something that a program has asked its nodes to do, and that somebody else can see.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Deed {
    Send(Vec<u8>),
    SendToEthereum(Vec<u8>),
    /// Send the OMB payment with this transaction ID.
    SendOmb(Word),
    Collect,
}

/// Kills a program: the next calls of its nodes count down, and the last one never returns.
#[derive(Clone, Default)]
pub struct Killer {
    pub left: Rc<Cell<Option<u32>>>,
    /// How many moments there were.
    pub calls: Rc<Cell<u32>>,
    /// Everything that the program has done, each thing once.
    pub deeds: Rc<RefCell<HashSet<Deed>>>,
    /// A copy of the journal somewhere else. It gets the new entries only after each call of the engine.
    pub copy: Rc<RefCell<Vec<Vec<u8>>>>,
}

struct Killed;

impl Killer {
    /// The program does something that others can see. Even the copy of the journal must know it already.
    fn deed(&self, what: Deed) {
        let copy = self.copy.borrow();
        let known = match &what {
            Deed::Send(raw) | Deed::SendToEthereum(raw) => {
                let end = [&(raw.len() as u64).to_be_bytes(), &raw[..]].concat();
                copy.iter().any(|entry| entry.ends_with(&end))
            }
            Deed::SendOmb(txid) => {
                let made = copy
                    .iter()
                    .find(|entry| entry.windows(32).any(|part| part == txid));
                // The number of the swap is in front of each entry.
                let out = |entry: &&Vec<u8>| entry[..4] == made.unwrap()[..4] && has(entry, b"payment out");
                made.is_some() && copy.iter().any(|entry| out(&entry))
            }
            Deed::Collect => true, // both chains show everything that this needs
        };
        assert!(known, "done before the copy of the journal has it: {what:?}");
        self.deeds.borrow_mut().insert(what);
    }

    fn moment(&self) {
        self.calls.set(self.calls.get() + 1);
        match self.left.get() {
            Some(0) => {
                self.left.set(None);
                resume_unwind(Box::new(Killed)) // this prints nothing
            }
            left => self.left.set(left.map(|left| left - 1)),
        }
    }

    /// Runs a call with a moment before it and one after it. So the program can die before anything has happened, and
    /// after it has happened but before anybody knows.
    fn around<T>(&self, call: impl FnOnce() -> T) -> T {
        self.moment();
        let result = call();
        self.moment();
        result
    }
}

fn has(entry: &[u8], text: &[u8]) -> bool {
    entry.windows(text.len()).any(|part| part == text)
}

/// The nodes and wallets of one side.
#[derive(Clone)]
pub struct Node {
    pub world: Shared,
    pub wallet: String,
    pub account: EvmAddress,
    pub killer: Killer,
    /// When the program was started.
    pub since: Rc<Cell<u64>>,
}

/// The account with which the program of a wallet pays on Ethereum.
pub fn payer(wallet: &str) -> EvmAddress {
    if wallet == "buyer" { [0xe1; 20] } else { [0xe2; 20] }
}

fn number(raw: &[u8]) -> usize {
    u64::from_be_bytes(raw.try_into().unwrap()) as usize
}

fn word(n: usize) -> Word {
    let mut word = [0; 32];
    word[24..].copy_from_slice(&(n as u64).to_be_bytes());
    word
}

impl Node {
    fn evm<T>(&self, call: impl FnOnce(&mut EvmChain) -> T) -> Result<T, NoAnswer> {
        self.killer.around(|| {
            let evm = &mut self.world.borrow_mut().evm;
            if evm.silent.contains(&self.account) {
                Err(NoAnswer("silent".into()))
            } else {
                Ok(call(evm))
            }
        })
    }

    fn ombre<T>(&self, call: impl FnOnce(&mut OmbreChain) -> T) -> Result<T, NoAnswer> {
        self.killer.around(|| {
            let ombre = &mut self.world.borrow_mut().ombre;
            if ombre.silent.contains(&self.wallet) {
                Err(NoAnswer("silent".into()))
            } else {
                Ok(call(ombre))
            }
        })
    }
}

impl Evm for Node {
    fn look(&mut self, place: &Place<'_>) -> Result<EvmView, NoAnswer> {
        assert_eq!(place.account, self.account);
        let (payer, since) = (payer(&self.wallet), self.since.get());
        self.evm(|evm| evm.view(place, payer, since))
    }

    fn sign(&mut self, order: &Order<'_>) -> Result<Signed, NoAnswer> {
        assert_eq!(
            (order.chain_id, order.account, order.factory),
            (ARBITRUM_ONE, self.account, FACTORY)
        );
        assert_eq!(order.escrow, order.terms.escrow(&FACTORY));
        assert_eq!(
            order.secret.is_some(),
            matches!(order.call, Call::Claim | Call::Refund)
        );
        let tx = evm::Tx {
            account: order.account,
            nonce: order.nonce,
            call: order.call,
            terms: order.terms.clone(),
            open_between: order.open_between,
            secret: order.secret.map(|secret| *secret.to_evm_word()),
            gas_limit: order.gas_limit,
            max_fee: order.max_fee,
            errand: None,
        };
        self.evm(|evm| {
            evm.txs.push(tx);
            let raw = (evm.txs.len() as u64 - 1).to_be_bytes().to_vec();
            Signed {
                hash: message_hash(&raw),
                raw,
            }
        })
    }

    fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.killer.deed(Deed::Send(raw.into()));
        self.evm(|evm| evm.send(number(raw)))
    }

    fn passage(&mut self, raw: &[u8], deposits: &[Word]) -> Result<Option<Passage>, NoAnswer> {
        assert!(!self.world.borrow().evm.without_ethereum.contains(&self.account));
        self.evm(|evm| evm.passage(number(raw), deposits))
    }

    fn sign_on_ethereum(&mut self, order: &EthereumOrder<'_>) -> Result<Signed, NoAnswer> {
        let payer = payer(&self.wallet);
        self.evm(|evm| {
            let raw = evm.sign_on_ethereum(payer, order);
            Signed {
                hash: message_hash(&raw),
                raw,
            }
        })
    }

    fn send_to_ethereum(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.killer.deed(Deed::SendToEthereum(raw.into()));
        self.evm(|evm| evm.send_to_ethereum(raw))
    }

    fn account(&mut self, account: &EvmAddress, on_ethereum: bool) -> Result<AccountView, NoAnswer> {
        self.evm(|evm| evm.account(account, on_ethereum))
    }

    fn errand_gas(&mut self, errand: &Errand) -> Result<u64, NoAnswer> {
        if matches!(&errand.task, Task::Create { code } if code.is_empty()) {
            return Err(NoAnswer("this would create nothing".into()));
        }
        self.evm(|_| 400_000)
    }

    fn sign_errand(&mut self, order: &ErrandOrder<'_>) -> Result<Signed, NoAnswer> {
        self.evm(|evm| {
            let raw = evm.sign_errand(order);
            Signed {
                hash: message_hash(&raw),
                raw,
            }
        })
    }

    fn errand_worked(&mut self, errand: &Errand, transactions: &[Word]) -> Result<bool, NoAnswer> {
        assert!(!transactions.is_empty());
        let account = |evm: &EvmChain| evm.latest.accounts.get(&errand.account).cloned();
        self.evm(|evm| !account(evm).is_some_and(|account| account.frozen))
    }
}

impl Ombre for Node {
    fn node(&mut self) -> Result<OmbreNode, NoAnswer> {
        self.ombre(|ombre| OmbreNode {
            nettype: Network::Regtest.nettype().into(),
            genesis: Network::Regtest.genesis(),
            height: ombre.height,
            synchronized: true,
        })
    }

    fn fixed(&mut self) -> Result<Option<u64>, NoAnswer> {
        self.ombre(|ombre| ombre.last_fixed(&self.wallet))?
    }

    fn new_address(&mut self) -> Result<String, NoAnswer> {
        self.ombre(|ombre| ombre.new_address(&self.wallet))
    }

    fn balance(&mut self) -> Result<u64, NoAnswer> {
        self.ombre(|ombre| ombre.balance(&self.wallet))
    }

    fn prove_reserve(&mut self, amount: u64, message: &str) -> Result<Reserve, NoAnswer> {
        let shown = self.ombre(|ombre| ombre.balance(&self.wallet))?;
        assert!(shown >= amount);
        Ok(reserve(shown, message))
    }

    fn check_reserve(&mut self, reserve: &Reserve, message: &str) -> Result<u64, NoAnswer> {
        let shown: u64 = reserve
            .address
            .strip_prefix("shows-")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        self.ombre(|_| {
            if *reserve == self::reserve(shown, message) {
                shown
            } else {
                0
            }
        })
    }

    fn incoming(&mut self, watch: &Watch<'_>) -> Result<Vec<Incoming>, NoAnswer> {
        assert_eq!(watch.joint.address(Network::Regtest), watch.address);
        let talked_at = watch.from_height + 100;
        assert!(self.world.borrow().talks.contains(&talked_at), "{talked_at}");
        self.ombre(|ombre| ombre.shown(watch.address))
    }

    fn make_payment(&mut self, address: &str, amount: u64) -> Result<Payment, NoAnswer> {
        let tx = self.ombre(|ombre| ombre.pay(&self.wallet, address, amount))?;
        let tx = tx.ok_or(NoAnswer("not enough OMB".into()))?;
        Ok(Payment {
            txid: word(tx),
            data: (tx as u64).to_be_bytes().to_vec(),
        })
    }

    fn send_payment(&mut self, payment: &Payment) -> Result<Sending, NoAnswer> {
        if self.world.borrow().ombre.deaf.contains(&self.wallet) {
            return Ok(Sending::Sent);
        }
        self.killer.deed(Deed::SendOmb(payment.txid));
        self.ombre(|ombre| ombre.send(number(&payment.data)))?
    }

    fn collect(
        &mut self,
        watch: &Watch<'_>,
        key: &JointSpendKey,
        to: &str,
    ) -> Result<Option<Word>, NoAnswer> {
        self.killer.deed(Deed::Collect);
        let (spend, view) = (*key.to_bytes(), *watch.joint.view_key().to_bytes());
        Ok(self
            .ombre(|ombre| ombre.sweep(watch.address, &spend, &view, to))?
            .map(word))
    }
}

/// A proof that this much OMB is there. It fits one message.
pub fn reserve(shown: u64, message: &str) -> Reserve {
    let hash = message_hash(format!("{shown} {message}").as_bytes());
    let proof = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    Reserve {
        address: format!("shows-{shown}"),
        proof,
    }
}

fn copy(engine: &Engine, killer: &Killer) {
    let mut copy = killer.copy.borrow_mut();
    let new = engine.journal().entries(copy.len()).unwrap();
    copy.extend(new);
}

/// One side with the real engine.
pub struct Program {
    pub engine: Option<Engine>,
    pub node: Node,
    pub limits: Limits,
    pub profile: ChainProfile,
    /// How much the clock of this computer is ahead.
    pub clock_error: i64,
    /// What the last step of each swap brought.
    pub last: Vec<(SwapId, Step)>,
    /// How often it was killed.
    pub killed: u32,
    /// How many steps have saved something.
    pub saved: usize,
}

impl Program {
    pub fn new(world: &Shared, role: Role) -> Self {
        let (wallet, account) = match role {
            Role::Buyer => ("buyer", BUYER),
            Role::Seller => ("seller", SELLER),
        };
        let node = Node {
            world: world.clone(),
            wallet: wallet.into(),
            account,
            killer: Killer::default(),
            since: Rc::new(Cell::new(START)),
        };
        let journal = Journal::in_memory().unwrap();
        let engine = Engine::open(journal, PROFILE, limits(), START).unwrap();
        Self {
            engine: Some(engine),
            node,
            limits: limits(),
            profile: PROFILE,
            clock_error: 0,
            last: Vec::new(),
            killed: 0,
            saved: 0,
        }
    }

    pub fn clock(&self) -> u64 {
        self.node
            .world
            .borrow()
            .time
            .checked_add_signed(self.clock_error)
            .unwrap()
    }

    /// Lets the engine do something with this side's nodes.
    pub fn with<T>(&mut self, call: impl FnOnce(&mut Engine, &mut Chains<'_>) -> T) -> T {
        let (mut evm, mut ombre, clock) = (self.node.clone(), self.node.clone(), self.clock());
        let mut chains = Chains {
            evm: &mut evm,
            ombre: &mut ombre,
            clock,
        };
        call(self.engine.as_mut().unwrap(), &mut chains)
    }

    /// Starts the program again. Only the journal is left, and everything that the program has done must be in it.
    pub fn restart(&mut self) {
        let journal = self.engine.take().unwrap().into_journal();
        let engine = Engine::open(journal, self.profile, self.limits.clone(), self.clock()).unwrap();
        let records = || engine.all().into_iter().filter_map(|id| engine.swap(id));
        let errands = || engine.all().into_iter().filter_map(|id| engine.errand(id));
        for deed in self.node.killer.deeds.borrow().iter() {
            let saved = match deed {
                Deed::Send(raw) | Deed::SendToEthereum(raw) => records()
                    .flat_map(|record| record.transactions())
                    .chain(errands().flat_map(|errand| errand.transactions()))
                    .any(|tx| tx.raw == *raw),
                Deed::SendOmb(txid) => records().any(|record| record.omb_payment() == Some(*txid)),
                Deed::Collect => true, // both chains show everything that this needs
            };
            assert!(saved, "done before it was saved: {deed:?}");
        }
        self.engine = Some(engine);
        self.node.since.set(self.node.world.borrow().time);
        self.copy();
    }

    /// Copies the new entries of the journal.
    pub fn copy(&mut self) {
        copy(self.engine.as_ref().unwrap(), &self.node.killer);
    }

    /// Lets the program do everything that it can do now. If it is killed, it starts again at the next call.
    pub fn work(&mut self) {
        let mut saved = 0;
        self.copy();
        let killer = self.node.killer.clone();
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.with(|engine, chains| {
                let mut last = Vec::new();
                for id in engine.unfinished() {
                    let mut steps = 0;
                    let step = loop {
                        let step = engine.step(id, chains).unwrap();
                        copy(engine, &killer);
                        steps += 1;
                        assert!(steps < 30, "the engine does not come to rest: {step:?}");
                        if step != Step::Moved {
                            break step;
                        }
                        saved += 1;
                    };
                    last.push((id, step));
                }
                last
            })
        }));
        self.saved += saved;
        match result {
            Ok(last) => self.last = last,
            Err(reason) => {
                if !reason.is::<Killed>() {
                    resume_unwind(reason);
                }
                self.killed += 1;
                self.restart();
            }
        }
    }

    pub fn outcome(&self, id: SwapId) -> Option<Outcome> {
        self.engine.as_ref().unwrap().swap(id).unwrap().outcome()
    }

    pub fn waits_for(&self) -> Waiting {
        match &self.last[..] {
            [(_, Step::Waiting(what))] => *what,
            other => panic!("one waiting swap expected, not {other:?}"),
        }
    }
}

/// The times at which something happens in a test: every minute in the first hours and around every deadline, and every
/// ten minutes otherwise.
pub fn times(from: u64, to: u64) -> impl Iterator<Item = u64> {
    const DEADLINES: [u64; 7] = [22, 30, 31, 48, 56, 57, 80];
    let near = |age: u64| DEADLINES.iter().any(|hour| age.abs_diff(hour * HOUR) <= 1200);
    (from.div_ceil(60)..=to / 60)
        .map(|minute| minute * 60)
        .filter(move |age| *age <= 5 * HOUR || age.is_multiple_of(600) || near(*age))
}

/// Two real programs that have agreed on a swap.
pub struct Pair {
    pub world: Shared,
    pub buyer: Program,
    pub seller: Program,
    pub asset: EvmAddress,
    pub ids: [SwapId; 2],
}

/// Lets two engines talk, the maker first. Gives the number of the swap in each journal.
pub fn talk(maker: &mut Program, taker: &mut Program, taker_role: Role, trade: Trade) -> [SwapId; 2] {
    let maker_role = if taker_role == Role::Buyer {
        Role::Seller
    } else {
        Role::Buyer
    };
    let (maker_account, taker_account) = (maker.node.account, taker.node.account);
    let mut offer = maker
        .with(|e, c| e.offer(maker_role, maker_account, trade.clone(), c))
        .unwrap();
    let (mut talk, first) = taker
        .with(|e, c| e.take(taker_role, taker_account, trade, c))
        .unwrap();
    let height = maker.node.world.borrow().ombre.height;
    maker.node.world.borrow_mut().talks.push(height);
    let mut for_maker = vec![first];
    let mut found = [None, None];
    while !for_maker.is_empty() {
        let mut for_taker = Vec::new();
        for message in for_maker.drain(..) {
            let reply = maker.with(|e, c| e.receive(&mut offer, &message, c)).unwrap();
            for_taker.extend(reply.messages);
            found[0] = reply.swap.or(found[0]);
        }
        for message in for_taker {
            let reply = taker.with(|e, c| e.receive(&mut talk, &message, c)).unwrap();
            for_maker.extend(reply.messages);
            found[1] = reply.swap.or(found[1]);
        }
    }
    found.map(Option::unwrap)
}

impl Pair {
    pub fn new(asset: EvmAddress) -> Self {
        Self::with_trade(trade(asset))
    }

    pub fn with_trade(trade: Trade) -> Self {
        let world = World::new();
        let mut buyer = Program::new(&world, Role::Buyer);
        let mut seller = Program::new(&world, Role::Seller);
        let asset = trade.asset;
        let [seller_id, buyer_id] = talk(&mut seller, &mut buyer, Role::Buyer, trade);
        Self {
            world,
            buyer,
            seller,
            asset,
            ids: [buyer_id, seller_id],
        }
    }

    /// Lets time pass. `each` decides at every moment what happens in the world and who is there: the buyer's and the
    /// seller's program work only if it says so.
    pub fn run(&mut self, from: u64, to: u64, mut each: impl FnMut(u64, &mut Self) -> [bool; 2]) {
        for age in times(from, to) {
            self.world.borrow_mut().advance(START + age);
            let [buyer, seller] = each(age, self);
            if buyer {
                self.buyer.work();
            }
            if seller {
                self.seller.work();
            }
        }
    }

    /// Both programs have come to an end that is fair, and it is what the chains show.
    pub fn assert_fair(&self, when: &str) {
        let outcomes = self
            .outcomes()
            .map(|outcome| outcome.unwrap_or_else(|| panic!("{when}: not over")));
        let expected = match outcomes {
            [Outcome::Swapped, Outcome::Swapped] => SWAPPED,
            [Outcome::Returned, Outcome::Returned | Outcome::NothingPaid] => NOTHING,
            [Outcome::NothingPaid, Outcome::NothingPaid] => NOTHING,
            other => panic!("{when}: {other:?}"),
        };
        assert_eq!(self.changes(), expected, "{when}: {outcomes:?}");
    }

    pub fn outcomes(&self) -> [Option<Outcome>; 2] {
        [self.buyer.outcome(self.ids[0]), self.seller.outcome(self.ids[1])]
    }

    /// What both sides have won or lost: the asset and the OMB.
    pub fn changes(&self) -> [(i128, i128); 2] {
        let world = self.world.borrow();
        [(BUYER, "buyer"), (SELLER, "seller")]
            .map(|(account, wallet)| (world.asset_change(account, self.asset), world.omb_change(wallet)))
    }

    pub fn escrow_state(&self) -> EscrowState {
        let world = self.world.borrow();
        world
            .evm
            .latest
            .escrows
            .values()
            .next()
            .map_or(EscrowState::None, |escrow| escrow.state)
    }

    /// The OMB payment, as it shows up at the joint address.
    pub fn payment(&self) -> Option<Incoming> {
        let record = self.seller.engine.as_ref().unwrap().swap(self.ids[1]).unwrap();
        self.world
            .borrow()
            .ombre
            .incoming(record.joint_address().unwrap())
            .first()
            .copied()
    }
}

pub const SWAPPED: [(i128, i128); 2] = [(-(PRICE as i128), OMB as i128), (PRICE as i128, -(OMB as i128))];
pub const NOTHING: [(i128, i128); 2] = [(0, 0), (0, 0)];

/// Everything that one side of a swap knows, in the hands of somebody who does not follow the rules.
pub struct Cheater {
    pub role: Role,
    pub account: EvmAddress,
    pub share: SpendShare,
    pub terms: EscrowTerms,
    pub joint: JointAccount,
    pub address: String,
}

/// A cheater against a real program. The cheater writes its part of the talk itself.
pub struct Duel {
    pub world: Shared,
    pub honest: Program,
    pub id: SwapId,
    pub cheater: Cheater,
    pub asset: EvmAddress,
}

impl Duel {
    /// The cheater takes the offer of the honest side.
    pub fn new(cheater_role: Role, asset: EvmAddress) -> Self {
        let world = World::new();
        let (honest_role, account) = match cheater_role {
            Role::Buyer => (Role::Seller, BUYER),
            Role::Seller => (Role::Buyer, SELLER),
        };
        let mut honest = Program::new(&world, honest_role);
        let honest_account = honest.node.account;
        let mut offer = honest
            .with(|e, c| e.offer(honest_role, honest_account, trade(asset), c))
            .unwrap();
        let mut send = |honest: &mut Program, message: &[u8]| {
            honest.with(|e, c| e.receive(&mut offer, message, c)).unwrap()
        };

        let nonce = [0xcc; 32];
        let body = Body::Take {
            trade: trade(asset),
            role: cheater_role,
            account,
            nonce,
        };
        let take = Message {
            deal: [0; 32],
            before: [0; 32],
            body,
        }
        .encode();
        let reply = send(&mut honest, &take);
        let Some(Message {
            deal: id,
            body:
                Body::Accept {
                    account: other,
                    nonce: other_nonce,
                    ..
                },
            ..
        }) = Message::decode(&reply.messages[0])
        else {
            panic!("the honest side should accept")
        };
        let times = PROFILE.times(20).unwrap();
        let sides = [(account, nonce), (other, other_nonce)];
        let [(buyer, buyer_nonce), (seller, seller_nonce)] = if cheater_role == Role::Buyer {
            sides
        } else {
            [sides[1], sides[0]]
        };
        let deal = Deal {
            network: Network::Regtest,
            omb_amount: OMB,
            omb_confirmations: 20,
            chain_id: ARBITRUM_ONE,
            factory: FACTORY,
            asset,
            asset_amount: PRICE,
            buyer,
            seller,
            t1_seconds: times.t1,
            t2_seconds: times.t2,
            buyer_nonce,
            seller_nonce,
        };
        let deal_id = deal.id().unwrap();
        assert_eq!(deal_id.to_word(), id, "both sides have the same deal");

        let (share, view) = (SpendShare::generate().unwrap(), ViewShare::generate().unwrap());
        let keys = Keys {
            public: share.public().to_bytes(),
            proof: KeyProof::new(&share, cheater_role, deal_id).unwrap().to_bytes(),
            view: *view.to_bytes(),
        };
        let joint = |other: &Keys| {
            let public = PublicShare::from_bytes(&other.public).unwrap();
            let other_view = ViewShare::from_bytes(&other.view).unwrap();
            let own = share.public();
            let (a, b) = if cheater_role == Role::Buyer {
                (own, public)
            } else {
                (public, own)
            };
            let joint = JointAccount::new([&a, &b], [&view, &other_view]).unwrap();
            (EscrowTerms::new(&deal, &a, &b).unwrap(), joint)
        };
        let before = message_hash(reply.messages.last().unwrap());
        let ((terms, joint), swap) = if cheater_role == Role::Buyer {
            let reply = send(
                &mut honest,
                &Message {
                    deal: id,
                    before,
                    body: Body::BuyerKeys(keys),
                }
                .encode(),
            );
            let Some(Message {
                body: Body::SellerKeys {
                    keys: other, address, ..
                },
                ..
            }) = Message::decode(&reply.messages[0])
            else {
                panic!("the seller should send the keys")
            };
            let joint = joint(&other);
            assert_eq!(joint.1.address(Network::Regtest), address);
            (joint, reply.swap.unwrap())
        } else {
            let Some(Message {
                body: Body::BuyerKeys(other),
                ..
            }) = Message::decode(&reply.messages[1])
            else {
                panic!("the buyer should send the keys")
            };
            let joint = joint(&other);
            let message = format!("Ombre Exchange v1 reserve:{}", hex(&id));
            let body = Body::SellerKeys {
                keys,
                address: joint.1.address(Network::Regtest),
                reserve: reserve(OMB, &message),
            };
            let reply = send(
                &mut honest,
                &Message {
                    deal: id,
                    before,
                    body,
                }
                .encode(),
            );
            (joint, reply.swap.unwrap())
        };
        let address = joint.address(Network::Regtest);
        let cheater = Cheater {
            role: cheater_role,
            account,
            share,
            terms,
            joint,
            address,
        };
        Self {
            world,
            honest,
            id: swap,
            cheater,
            asset,
        }
    }

    /// Lets time pass. `each` plays the cheater, and says whether the honest program is there.
    pub fn run(&mut self, from: u64, to: u64, mut each: impl FnMut(u64, &mut World, &Cheater) -> bool) {
        for age in times(from, to) {
            self.world.borrow_mut().advance(START + age);
            if each(age, &mut self.world.borrow_mut(), &self.cheater) {
                self.honest.work();
            }
        }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.honest.outcome(self.id)
    }

    /// What the honest side has won or lost: the asset and the OMB.
    pub fn change(&self) -> (i128, i128) {
        let world = self.world.borrow();
        let node = &self.honest.node;
        (
            world.asset_change(node.account, self.asset),
            world.omb_change(&node.wallet),
        )
    }
}

impl Cheater {
    pub fn call(&self, world: &mut World, call: Call) {
        let secret = matches!(call, Call::Claim | Call::Refund).then(|| *self.share.to_evm_word());
        world.evm.force(self.account, call, &self.terms, secret);
    }

    pub fn escrow<'a>(&self, world: &'a World) -> Option<&'a evm::Escrow> {
        world.evm.latest.escrows.get(&self.terms.escrow(&FACTORY))
    }

    pub fn state(&self, world: &World) -> EscrowState {
        self.escrow(world)
            .map_or(EscrowState::None, |escrow| escrow.state)
    }

    /// Pays into the escrow, as a dishonest buyer.
    pub fn open(&self, world: &mut World) {
        if self.terms.asset != ETH {
            self.call(world, Call::Approve(self.terms.amount));
        }
        self.call(world, Call::Open);
    }

    /// Takes the OMB as soon as the other side's secret shows up in any transaction, even in one that failed.
    pub fn steal(&self, world: &mut World) {
        let other = if self.role == Role::Buyer {
            Call::Claim
        } else {
            Call::Refund
        };
        let published = world
            .evm
            .txs
            .iter()
            .filter(|tx| tx.call == other)
            .find_map(|tx| tx.secret);
        let Some(share) = published.and_then(|word| SpendShare::from_evm_word(&word).ok()) else {
            return;
        };
        let Ok(key) = self.joint.spend_key(&self.share, &share) else {
            return;
        };
        let view = *self.joint.view_key().to_bytes();
        world.ombre.sweep(&self.address, &key.to_bytes(), &view, "thief");
    }
}

/// Does something with each item, on all processors.
pub fn on_all_processors<T: Sync>(items: &[T], each: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    each(item);
                }
            });
        }
    });
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
