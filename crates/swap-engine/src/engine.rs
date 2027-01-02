// SPDX-License-Identifier: BSD-3-Clause
//! Brings swaps to their end, one small step after the other.

use crate::chain::{
    Call, Chains, ErrandOrder, EscrowState, EthereumOrder, EthereumView, EvmView, NoAnswer, Order, Place,
    Sending, Signed, Snapshot, Watch,
};
use crate::decide::{self, Arrival, Deadlines, Fixed, Next, OmbView, View, Waiting, turn};
use crate::errand::{Errand, ErrandRecord, Task};
use crate::journal::{Journal, JournalError, Line};
use crate::profile::{ChainProfile, ETH, Limits};
use crate::record::{Agreed, Entry, Outcome, Record, SignedCall, Start, SwapId, WrongEntry};
use core::fmt;
use std::collections::BTreeMap;
use swap_keys::{EvmAddress, Network, Word};

/// A transaction that works is in a block after this time.
const MINUTE: u64 = 60;
/// The longest time between two tries of a transaction that has no effect.
const LONGEST_PAUSE: u64 = 2 * 3600;

/// The engine cannot go on with a swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// The journal could not be read or written. Nothing works any more until the program has been started again.
    Journal(JournalError),
    /// There is no such swap.
    UnknownSwap,
    /// Things do not fit together: a node tells something wrong, or a program has a mistake. Nothing was done.
    Contradiction(&'static str),
    /// It is too late to cancel this, because this side may have paid.
    TooLate,
    /// This swap cannot be given up, because it can still go on by itself.
    StillGoing,
    /// Only a swap that was given up can be taken up again.
    NotGivenUp,
    /// Something else uses the account.
    AccountInUse,
    /// A node gave no answer, or said why this cannot work.
    NoAnswer(NoAnswer),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Journal(error) => error.fmt(f),
            Self::UnknownSwap => f.write_str("there is no such swap"),
            Self::Contradiction(what) => write!(f, "this does not fit together: {what}"),
            Self::TooLate => f.write_str("it is too late to cancel this"),
            Self::StillGoing => f.write_str("this swap can still go on by itself"),
            Self::NotGivenUp => f.write_str("only a swap that was given up can be taken up again"),
            Self::AccountInUse => {
                f.write_str("a swap or something else that is not finished uses this account")
            }
            Self::NoAnswer(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<JournalError> for EngineError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<WrongEntry> for EngineError {
    fn from(error: WrongEntry) -> Self {
        Self::Contradiction(error.0)
    }
}

/// What one step brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Something was saved. The next step can follow at once.
    Moved,
    /// Nothing more can be done until something changes.
    Waiting(Waiting),
    /// A node or wallet did not do what it was asked for. The next step repeats it.
    NoAnswer(NoAnswer),
    /// The swap is over.
    Finished(Outcome),
    /// The errand is over.
    ErrandDone {
        /// Whether it did what it should.
        worked: bool,
    },
}

/// All swaps of one user on one EVM chain.
pub struct Engine {
    journal: Journal,
    pub(crate) profile: ChainProfile,
    pub(crate) limits: Limits,
    swaps: BTreeMap<SwapId, Record>,
    errands: BTreeMap<SwapId, ErrandRecord>,
    /// The journal has failed, so it is not certain what is on the disk.
    broken: Option<JournalError>,
}

impl Engine {
    /// Reads all swaps from the journal. Talks that were not finished end here, because nothing was paid yet.
    pub fn open(
        journal: Journal,
        profile: ChainProfile,
        limits: Limits,
        clock: u64,
    ) -> Result<Self, EngineError> {
        let (mut swaps, mut errands) = (BTreeMap::<_, Record>::new(), BTreeMap::<_, ErrandRecord>::new());
        for Line {
            swap,
            time,
            kind,
            content,
        } in journal.lines()?
        {
            let entry = Entry::decode(&kind, &content)
                .map_err(|_| EngineError::Contradiction("the journal has a line that cannot be read"))?;
            match (entry, swaps.get_mut(&swap), errands.get_mut(&swap)) {
                (Entry::Start(start), None, None) => drop(swaps.insert(swap, Record::new(*start)?)),
                (Entry::Errand(errand), None, None) => drop(errands.insert(swap, *errand)),
                (entry, Some(record), _) => record.apply(time, entry)?,
                (entry, None, Some(errand)) => errand.apply(time, entry)?,
                (_, None, None) => {
                    return Err(EngineError::Contradiction(
                        "the journal has a swap without a beginning",
                    ));
                }
            }
        }
        let mut chains = swaps.values().map(|record| record.start.deal.chain_id);
        let mut others = errands.values().map(|errand| errand.chain_id);
        if chains.any(|chain| chain != profile.chain_id) || others.any(|chain| chain != profile.chain_id) {
            return Err(EngineError::Contradiction("the journal belongs to another chain"));
        }
        let mut engine = Self {
            journal,
            profile,
            limits,
            swaps,
            errands,
            broken: None,
        };
        for id in engine.unfinished() {
            if engine
                .swaps
                .get(&id)
                .is_some_and(|record| record.agreed.is_none())
            {
                engine.save(id, clock, Entry::Finished(Outcome::NothingPaid))?;
            }
        }
        Ok(engine)
    }

    /// Gives the journal back, for example to open it again.
    pub fn into_journal(self) -> Journal {
        self.journal
    }

    /// The journal, for example to copy its new entries. Nothing that a call has saved is done within the same call. So
    /// whoever copies them after every call, and before a message goes out, has a copy that is never behind.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// The numbers of all swaps and errands, from the oldest to the newest.
    pub fn all(&self) -> Vec<SwapId> {
        let mut all: Vec<SwapId> = self.swaps.keys().chain(self.errands.keys()).copied().collect();
        all.sort_unstable();
        all
    }

    /// The swaps and errands that are still going on.
    pub fn unfinished(&self) -> Vec<SwapId> {
        let going_on = |id: &SwapId| {
            self.swaps.get(id).is_some_and(|record| record.outcome.is_none())
                || self.errands.get(id).is_some_and(|errand| errand.worked.is_none())
        };
        self.all().into_iter().filter(going_on).collect()
    }

    /// Everything that is known about one swap.
    pub fn swap(&self, id: SwapId) -> Option<&Record> {
        self.swaps.get(&id)
    }

    /// Everything that is known about one errand.
    pub fn errand(&self, id: SwapId) -> Option<&ErrandRecord> {
        self.errands.get(&id)
    }

    /// The moments that matter in a swap, once its escrow is open.
    pub fn deadlines(&self, id: SwapId) -> Option<Deadlines> {
        let record = self.swaps.get(&id)?;
        Some(Deadlines::new(
            record.opened_at?,
            &record.start.times,
            &self.profile,
        ))
    }

    pub(crate) fn records(&self) -> impl Iterator<Item = &Record> {
        self.swaps.values().filter(|record| record.outcome.is_none())
    }

    fn open_errands(&self) -> impl Iterator<Item = &Errand> {
        let open = self.errands.values().filter(|errand| errand.worked.is_none());
        open.map(|errand| &errand.errand)
    }

    /// Looks at the chains and does one thing for this swap or errand. Call it again at once after [`Step::Moved`], and
    /// after a short time otherwise.
    pub fn step(&mut self, id: SwapId, chains: &mut Chains<'_>) -> Result<Step, EngineError> {
        self.check()?;
        if self.errands.contains_key(&id) {
            return self.step_errand(id, chains);
        }
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        if let Some(outcome) = record.outcome {
            return Ok(Step::Finished(outcome));
        }
        let view = self.look(record, chains)?;

        // An OMB payment that may be out must get into a block, whatever else happens. Only then is it certain where
        // these OMB are. If it had all its confirmations and Ombre has undone even that, the swap goes on as before.
        let missing = view.omb.is_some_and(|omb| omb.arrival == Arrival::Missing);
        if let Some(payment) = &record.payment
            && record.payment_out
            && !record.payment_impossible
            && missing
            && chains.ombre.send_payment(payment) == Ok(Sending::Impossible)
            && !record.delivered
        {
            self.save(id, chains.clock, Entry::PaymentImpossible)?;
            return Ok(Step::Moved);
        }

        let entry = match decide::next(record, &view, &self.profile) {
            Next::Wait(what) => return Ok(Step::Waiting(what)),
            Next::Save(entry) => entry,
            Next::Send {
                call,
                directly,
                through_ethereum,
            } => {
                let Some(evm) = &view.evm else {
                    return Ok(Step::Waiting(Waiting::EvmNode));
                };
                return self.send(id, call, directly, through_ethereum, evm, chains);
            }
            Next::MakePayment => {
                if self.wallet_is_busy(id, chains) {
                    return Ok(Step::Waiting(Waiting::Wallet));
                }
                let address = record.joint_address().unwrap_or_default();
                match chains.ombre.make_payment(address, record.start.deal.omb_amount) {
                    Ok(payment) => Entry::Payment(payment),
                    Err(error) => return Ok(Step::NoAnswer(error)),
                }
            }
            Next::Collect => match collect(record, chains)? {
                Ok(Some(txid)) => Entry::Collected { txid },
                Ok(None) => return Ok(Step::Waiting(Waiting::Collecting)),
                Err(error) => return Ok(Step::NoAnswer(error)),
            },
        };
        self.save(id, chains.clock, entry)?;
        Ok(Step::Moved)
    }

    /// Ends a swap for which this side has paid nothing. The other side loses nothing either: a buyer who has opened
    /// the escrow gets the payment back. An errand can end in the same way, as long as nothing is signed for it.
    pub fn cancel(&mut self, id: SwapId, clock: u64) -> Result<(), EngineError> {
        self.check()?;
        if let Some(errand) = self.errands.get(&id) {
            if errand.worked.is_some() || !errand.signed.is_empty() {
                return Err(EngineError::TooLate);
            }
            return self.save(id, clock, Entry::ErrandDone { worked: false });
        }
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        if record.outcome.is_some() || record.has_signed(Call::Open) || record.payment_out {
            return Err(EngineError::TooLate);
        }
        self.save(id, clock, Entry::Finished(Outcome::NothingPaid))
    }

    /// Lets a payment that failed go to another address, because this side's own account cannot receive it. Without
    /// that, the engine tries the own account again and again. It can be changed until the payment has arrived.
    pub fn pay_out_to(&mut self, id: SwapId, to: EvmAddress, clock: u64) -> Result<(), EngineError> {
        self.check()?;
        self.save(id, clock, Entry::Recipient(to))
    }

    /// Ends a swap in which this side has taken the payment, but the payment never leaves the escrow: the issuer of the
    /// token has frozen it for good, or taken it away. That frees the account.
    pub fn give_up(&mut self, id: SwapId, chains: &mut Chains<'_>) -> Result<(), EngineError> {
        self.check()?;
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        let taking = record.has_signed(Call::Claim) || record.has_signed(Call::Refund);
        if record.outcome.is_some() || !taking {
            return Err(EngineError::StillGoing);
        }
        let evm = self.look(record, chains)?.evm;
        let unknown = NoAnswer("the state of the escrow is unknown".into());
        let evm = evm.ok_or(EngineError::NoAnswer(unknown))?;
        if !decide::is_unpaid(record.role(), &evm) {
            return Err(EngineError::StillGoing);
        }
        self.save(id, chains.clock, Entry::Finished(Outcome::Unpaid))
    }

    /// Takes a swap up again that was given up, for example because the issuer lets the token move again.
    pub fn resume(&mut self, id: SwapId, clock: u64) -> Result<(), EngineError> {
        self.check()?;
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        if record.outcome != Some(Outcome::Unpaid) {
            return Err(EngineError::NotGivenUp);
        }
        if self.uses(&record.account()) {
            return Err(EngineError::AccountInUse);
        }
        self.save(id, clock, Entry::Resumed)
    }

    /// Begins something that the user wants to do with an account apart from the swaps. [`Engine::step`] does it.
    pub fn begin_errand(&mut self, errand: Errand, chains: &mut Chains<'_>) -> Result<SwapId, EngineError> {
        self.check()?;
        // All swaps pay with the same account on Ethereum.
        let in_use = if errand.on_ethereum {
            self.records().next().is_some() || self.errand_on_ethereum()
        } else {
            self.uses(&errand.account)
        };
        if in_use {
            return Err(EngineError::AccountInUse);
        }
        let gas_limit = chains.evm.errand_gas(&errand).map_err(EngineError::NoAnswer)?;
        let record = ErrandRecord::new(errand, self.profile.chain_id, gas_limit);
        let id = self.next_id();
        self.write(&[line(id, chains.clock, record.encode())])?;
        self.errands.insert(id, record);
        Ok(id)
    }

    /// Whether an unfinished swap or errand uses this account. When it is over, the next swap can use the account, and
    /// the ETH that is left for fees there.
    pub fn uses(&self, account: &EvmAddress) -> bool {
        let mut errands = self.open_errands();
        self.records().any(|record| record.account() == *account)
            || errands.any(|errand| !errand.on_ethereum && errand.account == *account)
    }

    /// Whether an errand uses the account on Ethereum. All swaps need it.
    pub(crate) fn errand_on_ethereum(&self) -> bool {
        self.open_errands().any(|errand| errand.on_ethereum)
    }

    fn next_id(&self) -> SwapId {
        let last = self.swaps.keys().last().max(self.errands.keys().last());
        SwapId(last.map_or(1, |last| last.0.saturating_add(1)))
    }

    /// Begins a swap. A seller knows the other side's keys at once, a buyer does not.
    pub(crate) fn begin(
        &mut self,
        clock: u64,
        start: Start,
        agreed: Option<Entry>,
    ) -> Result<SwapId, EngineError> {
        self.check()?;
        let id = self.next_id();
        let mut record = Record::new(start)?;
        let mut lines = vec![line(id, clock, record.start.encode())];
        if let Some(entry) = agreed {
            lines.push(line(id, clock, entry.encode()));
            record.apply(clock, entry)?;
        }
        self.write(&lines)?;
        self.swaps.insert(id, record);
        Ok(id)
    }

    /// Adds an entry to a swap or errand. First the record in memory takes it over, because that is where an entry that
    /// does not fit is refused, and then it goes to the disk. If the disk fails, nothing works any more until the next
    /// start. So nobody ever acts on an entry that is not on the disk.
    pub(crate) fn save(&mut self, id: SwapId, clock: u64, entry: Entry) -> Result<(), EngineError> {
        self.check()?;
        let line = line(id, clock, entry.encode());
        if let Some(record) = self.swaps.get_mut(&id) {
            record.apply(clock, entry)?;
        } else {
            let errand = self.errands.get_mut(&id).ok_or(EngineError::UnknownSwap)?;
            errand.apply(clock, entry)?;
        }
        self.write(&[line])
    }

    fn write(&mut self, lines: &[Line]) -> Result<(), EngineError> {
        if let Err(error) = self.journal.append(lines) {
            self.broken = Some(error);
        }
        self.check()
    }

    fn check(&self) -> Result<(), EngineError> {
        self.broken.clone().map_or(Ok(()), |error| Err(error.into()))
    }

    /// Reads everything about one swap from both chains.
    fn look(&self, record: &Record, chains: &mut Chains<'_>) -> Result<View, EngineError> {
        let mut view = View {
            clock: chains.clock,
            evm: None,
            omb: None,
        };
        let Some(agreed) = &record.agreed else {
            return Ok(view);
        };
        view.omb = look_at_omb(record, agreed, chains);
        let place = Place {
            clock: chains.clock,
            account: record.account(),
            asset: agreed.terms.asset,
            factory: record.start.deal.factory,
            escrow: Some((agreed.escrow, &agreed.terms)),
        };
        if let Ok(evm) = chains.evm.look(&place) {
            check_evm(&evm, record)?;
            view.evm = Some(evm);
        }
        Ok(view)
    }

    /// Whether another OMB payment is on its way. Two at the same time could use the same coins.
    fn wallet_is_busy(&self, id: SwapId, chains: &mut Chains<'_>) -> bool {
        let others = self
            .swaps
            .iter()
            .filter(|(other, record)| **other != id && record.outcome.is_none());
        others
            .map(|(_, record)| record)
            .any(|record| match &record.agreed {
                Some(agreed) if record.payment.is_some() && !record.delivered => {
                    let omb = look_at_omb(record, agreed, chains);
                    !omb.is_some_and(|omb| omb.arrival >= Arrival::Block)
                }
                _ => false,
            })
    }

    /// Brings a transaction into a block. It is signed with the next number of the account. So of all transactions
    /// that are not in a block yet, only one can ever run.
    fn send(
        &mut self,
        id: SwapId,
        call: Call,
        directly: bool,
        through_ethereum: Option<u64>,
        evm: &EvmView,
        chains: &mut Chains<'_>,
    ) -> Result<Step, EngineError> {
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        let patience = self.profile.stuck_after;
        let attempt = attempt(
            &record.signed,
            call,
            evm.nonce,
            evm.gas_price,
            chains.clock,
            patience,
        );
        let (signed, waited) = match attempt {
            Attempt::Repeat(signed, waited) => (signed.clone(), waited),
            Attempt::Pause => return Ok(Step::Waiting(Waiting::NextTry(call))),
            Attempt::Sign => return self.sign(id, call, evm, chains),
        };

        // One way may work while the other one does not.
        let sent = if directly {
            chains.evm.send(&signed.raw)
        } else {
            Ok(())
        };
        if let (Some(safe), Some(ethereum)) = (through_ethereum, &evm.ethereum) {
            // Shortly before the last safe moment, there is no time to be patient.
            let time_left = safe.checked_sub(evm.real_time(chains.clock));
            let hurry = waited >= MINUTE && time_left.is_some_and(|left| left < patience);
            if evm.alive == Some(false) || waited >= patience || hurry {
                // What is in the inbox already gets out of it first.
                let same = |other: &&SignedCall| (other.call, other.nonce) == (signed.call, signed.nonce);
                let mut same = record.signed.iter().filter(same);
                let in_inbox = same.find(|other| {
                    other.max_fee >= evm.gas_price && record.has_signed(Call::Deposit(other.hash))
                });
                let carried = in_inbox.cloned().unwrap_or(signed);
                let step = self.send_through_ethereum(id, &carried, ethereum, chains)?;
                if step != Step::Waiting(Waiting::Transaction(call)) {
                    return Ok(step);
                }
            }
        }
        Ok(match sent {
            Ok(()) => Step::Waiting(Waiting::Transaction(call)),
            Err(error) => Step::NoAnswer(error),
        })
    }

    /// Signs a transaction for the chain of the swap and saves it. The next step sends it.
    fn sign(
        &mut self,
        id: SwapId,
        call: Call,
        evm: &EvmView,
        chains: &mut Chains<'_>,
    ) -> Result<Step, EngineError> {
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        let Some(agreed) = &record.agreed else {
            return Err(EngineError::Contradiction("a call without keys"));
        };
        let gas_limit = self.profile.gas_limit(call, evm.data_gas);
        let payment = if call == Call::Open && agreed.terms.asset == ETH {
            agreed.terms.amount
        } else {
            0
        };
        let margin = match call {
            Call::Approve(_) | Call::Open => self.profile.fee_margin,
            _ => self.profile.urgent_margin,
        };
        let affordable = evm.eth.saturating_sub(payment) / u128::from(gas_limit.max(1));
        let max_fee = evm.gas_price.saturating_mul(margin.into()).min(affordable);
        if max_fee < evm.gas_price {
            return Ok(Step::Waiting(Waiting::Fees));
        }
        let order = Order {
            call,
            chain_id: record.start.deal.chain_id,
            account: record.account(),
            nonce: evm.nonce,
            factory: record.start.deal.factory,
            escrow: agreed.escrow,
            terms: &agreed.terms,
            open_between: (
                chains.clock.saturating_sub(self.profile.clock_tolerance),
                record.start.open_by,
            ),
            secret: matches!(call, Call::Claim | Call::Refund).then_some(&record.start.spend),
            gas_limit,
            max_fee,
        };
        let signed = chains.evm.sign(&order);
        self.save_signed(id, call, evm.nonce, max_fee, signed, chains.clock)
    }

    /// Brings a signed transaction into the chain through Ethereum: into the inbox there, and out of it by force if
    /// the chain leaves it there for too long. What was sent for that is in the journal, so it is paid only once.
    fn send_through_ethereum(
        &mut self,
        id: SwapId,
        carried: &SignedCall,
        ethereum: &EthereumView,
        chains: &mut Chains<'_>,
    ) -> Result<Step, EngineError> {
        let record = self.swaps.get(&id).ok_or(EngineError::UnknownSwap)?;
        let deposit = Call::Deposit(carried.hash);
        let deposits: Vec<Word> = record
            .signed
            .iter()
            .filter(|s| s.call == deposit)
            .map(|s| s.hash)
            .collect();
        let passage = match chains.evm.passage(&carried.raw, &deposits) {
            Ok(Some(passage)) => passage,
            Ok(None) => return Ok(Step::Waiting(Waiting::Transaction(carried.call))),
            Err(error) => return Ok(Step::NoAnswer(error)),
        };
        let call = if passage.force {
            Call::Force(carried.hash)
        } else {
            deposit
        };
        let (nonce, price, patience) = (ethereum.nonce, ethereum.gas_price, self.profile.stuck_after);
        match attempt(&record.signed, call, nonce, price, chains.clock, patience) {
            Attempt::Repeat(signed, _) => {
                return Ok(match chains.evm.send_to_ethereum(&signed.raw) {
                    Ok(()) => Step::Waiting(Waiting::Transaction(carried.call)),
                    Err(error) => Step::NoAnswer(error),
                });
            }
            Attempt::Pause => return Ok(Step::Waiting(Waiting::NextTry(call))),
            Attempt::Sign => {}
        }

        // All swaps share the account on Ethereum. Another one with the same number would replace this one, so each one
        // gets some time. After that, the new one must offer an eighth more.
        let same_number = self.swaps.values().flat_map(|record| &record.signed);
        let same_number = same_number.filter(|other| other.call.is_on_ethereum() && other.nonce == nonce);
        let last = same_number.clone().map(|other| other.at).max();
        if last.is_some_and(|last| chains.clock.saturating_sub(last) < patience)
            && !same_number.clone().any(|other| other.call == call)
        {
            return Ok(Step::Waiting(Waiting::Transaction(call)));
        }
        let least = least_fee(same_number, price);
        let gas_limit = self.profile.gas_limit(call, 0);
        let affordable = ethereum.eth / u128::from(gas_limit.max(1));
        let wanted = price.saturating_mul(self.profile.fee_margin.into()).max(least);
        let max_fee = wanted.min(affordable);
        if max_fee < least {
            return Ok(Step::Waiting(Waiting::EthereumFees));
        }
        let order = EthereumOrder {
            passage: &passage,
            nonce,
            gas_limit,
            max_fee,
        };
        let signed = chains.evm.sign_on_ethereum(&order);
        self.save_signed(id, call, nonce, max_fee, signed, chains.clock)
    }

    /// Does one thing for an errand. It has only one transaction, so there is not much to decide.
    fn step_errand(&mut self, id: SwapId, chains: &mut Chains<'_>) -> Result<Step, EngineError> {
        let record = self.errands.get(&id).ok_or(EngineError::UnknownSwap)?;
        if let Some(worked) = record.worked {
            return Ok(Step::ErrandDone { worked });
        }
        let (errand, clock) = (&record.errand, chains.clock);
        let view = match chains.evm.account(&errand.account, errand.on_ethereum) {
            Ok(view) => view,
            Err(error) => return Ok(Step::NoAnswer(error)),
        };
        // As soon as a transaction with this number is in a block, no other one can ever run.
        let ran = |nonce| record.signed.iter().any(|signed| signed.nonce < nonce);
        if ran(view.final_nonce) {
            let hashes: Vec<Word> = record.signed.iter().map(|signed| signed.hash).collect();
            return match chains.evm.errand_worked(errand, &hashes) {
                Ok(worked) => {
                    self.save(id, clock, Entry::ErrandDone { worked })?;
                    Ok(Step::Moved)
                }
                Err(error) => Ok(Step::NoAnswer(error)),
            };
        }
        if ran(view.nonce) {
            return Ok(Step::Waiting(Waiting::Final));
        }
        let (price, patience) = (view.gas_price, self.profile.stuck_after);
        if let Attempt::Repeat(signed, _) =
            attempt(&record.signed, Call::Errand, view.nonce, price, clock, patience)
        {
            let sent = if errand.on_ethereum {
                chains.evm.send_to_ethereum(&signed.raw)
            } else {
                chains.evm.send(&signed.raw)
            };
            return Ok(match sent {
                Ok(()) => Step::Waiting(Waiting::Transaction(Call::Errand)),
                Err(error) => Step::NoAnswer(error),
            });
        }

        let least = least_fee(record.signed.iter(), price);
        let wanted = price.saturating_mul(self.profile.fee_margin.into()).max(least);
        let gas = u128::from(record.gas_limit.max(1));
        let (eth, max_fee) = match errand.task {
            // What is left of the fee stays in the account.
            Task::SendEth { amount: None, .. } => {
                (view.eth.saturating_sub(gas.saturating_mul(wanted)), wanted)
            }
            Task::SendEth {
                amount: Some(amount), ..
            } => (amount, wanted.min(view.eth.saturating_sub(amount) / gas)),
            _ => (0, wanted.min(view.eth / gas)),
        };
        let nothing = eth == 0 && matches!(errand.task, Task::SendEth { .. });
        if max_fee < least || nothing {
            return Ok(Step::Waiting(Waiting::Fees));
        }
        let order = ErrandOrder {
            errand,
            eth,
            nonce: view.nonce,
            gas_limit: record.gas_limit,
            max_fee,
        };
        let signed = chains.evm.sign_errand(&order);
        self.save_signed(id, Call::Errand, view.nonce, max_fee, signed, clock)
    }

    fn save_signed(
        &mut self,
        id: SwapId,
        call: Call,
        nonce: u64,
        max_fee: u128,
        signed: Result<Signed, NoAnswer>,
        clock: u64,
    ) -> Result<Step, EngineError> {
        match signed {
            Ok(Signed { hash, raw }) => {
                let entry = Entry::Signed {
                    call,
                    nonce,
                    max_fee,
                    hash,
                    raw,
                };
                self.save(id, clock, entry)?;
                Ok(Step::Moved)
            }
            Err(error) => Ok(Step::NoAnswer(error)),
        }
    }
}

/// What to do about a transaction that is needed now.
enum Attempt<'a> {
    /// Send this one again. The first one with this number was signed so many seconds ago.
    Repeat(&'a SignedCall, u64),
    /// The last one was in a block and had no effect. Wait before the next one.
    Pause,
    /// Sign a new one with the next number of the account.
    Sign,
}

fn attempt(
    signed: &[SignedCall],
    call: Call,
    nonce: u64,
    gas_price: u128,
    clock: u64,
    patience: u64,
) -> Attempt<'_> {
    let same = || signed.iter().filter(|signed| signed.call == call);
    let open = || same().filter(|signed| signed.nonce == nonce);
    if let Some(signed) = open().rfind(|signed| signed.max_fee >= gas_price) {
        let first = open().map(|signed| signed.at).min().unwrap_or(signed.at);
        return Attempt::Repeat(signed, clock.saturating_sub(first));
    }
    // Earlier ones were in a block and had no effect. The pauses get longer, so that this does not use up the ETH.
    let failed = same().filter(|signed| signed.nonce < nonce);
    if let Some(last) = failed.clone().map(|signed| signed.at).max() {
        let doublings = u32::try_from(failed.count().saturating_sub(1)).unwrap_or(u32::MAX);
        let pause = 2u64
            .checked_pow(doublings)
            .unwrap_or(u64::MAX)
            .saturating_mul(patience);
        if clock.saturating_sub(last) < pause.min(LONGEST_PAUSE) {
            return Attempt::Pause;
        }
    }
    Attempt::Sign
}

/// The least that a new transaction must offer for one unit of gas, so that it takes the place of all others with the
/// same number: an eighth more than any of them.
fn least_fee<'a>(same_number: impl Iterator<Item = &'a SignedCall>, price: u128) -> u128 {
    let fees = same_number.map(|other| other.max_fee.saturating_add(other.max_fee / 8).saturating_add(1));
    fees.max().unwrap_or(0).max(price)
}

fn line(swap: SwapId, time: u64, (kind, content): (&str, Vec<u8>)) -> Line {
    Line {
        swap,
        time,
        kind: kind.into(),
        content,
    }
}

fn watch<'a>(record: &'a Record, agreed: &'a Agreed) -> Watch<'a> {
    Watch {
        joint: &agreed.joint,
        address: &agreed.address,
        from_height: record.start.from_height,
    }
}

/// What this side's own node shows at the joint address, if the node can be trusted with that.
fn look_at_omb(record: &Record, agreed: &Agreed, chains: &mut Chains<'_>) -> Option<OmbView> {
    let deal = &record.start.deal;
    let height = check_ombre(deal.network, chains)?;
    // First the checkpoint, and then the wallet: what it shows then in one of these blocks is there for good. The other
    // way round, Ombre could undo the payment in between, and make another block final.
    let fixed = if record.needs_checkpoint() {
        Fixed::ask(chains.ombre)
    } else {
        Fixed::Unknown
    };
    let incoming = chains.ombre.incoming(&watch(record, agreed)).ok()?;
    let (amount, confirmations) = (deal.omb_amount, deal.omb_confirmations);
    Some(OmbView::new(
        &incoming,
        amount,
        confirmations,
        fixed,
        fixed.keeps_up(height),
    ))
}

/// The height of the user's own Ombre node, if it is on the right network and has all blocks.
pub(crate) fn check_ombre(network: Network, chains: &mut Chains<'_>) -> Option<u64> {
    let node = chains.ombre.node().ok()?;
    let right = node.nettype == network.nettype() && node.genesis == network.genesis();
    (right && node.synchronized).then_some(node.height)
}

/// The contract and this program must agree on whose turn it is, and nothing final can have been undone.
fn check_evm(evm: &EvmView, record: &Record) -> Result<(), EngineError> {
    let deal = &record.start.deal;
    if evm.chain_id != deal.chain_id {
        return Err(EngineError::Contradiction("the node belongs to another chain"));
    }
    let fits = |s: &Snapshot| {
        let age = s.time.checked_sub(s.opened_at);
        let expected = age.map(|age| turn(s.state, age, deal.t1_seconds, deal.t2_seconds));
        let exists = s.state != EscrowState::None;
        exists == (s.opened_at != 0) && expected == Some(s.turn)
    };
    let (latest, fixed) = (&evm.latest, &evm.fixed);
    let follows = fixed.time <= latest.time
        && match fixed.state {
            EscrowState::None => true,
            EscrowState::Open => latest.state != EscrowState::None,
            EscrowState::Ready => !matches!(latest.state, EscrowState::None | EscrowState::Open),
            EscrowState::Claimed | EscrowState::Refunded => latest.state == fixed.state,
        };
    if !fits(latest) || !fits(fixed) || !follows {
        return Err(EngineError::Contradiction("the node's answers about the escrow"));
    }
    Ok(())
}

/// Collects the OMB with the keys of both sides.
fn collect(
    record: &Record,
    chains: &mut Chains<'_>,
) -> Result<Result<Option<swap_keys::Word>, NoAnswer>, EngineError> {
    let (Some(agreed), Some(revealed)) = (&record.agreed, &record.revealed) else {
        return Err(EngineError::Contradiction(
            "nothing can be collected without both halves of the key",
        ));
    };
    let key = agreed
        .joint
        .spend_key(&record.start.spend, revealed)
        .map_err(|_| EngineError::Contradiction("the two halves of the key do not fit"))?;
    Ok(chains
        .ombre
        .collect(&watch(record, agreed), &key, &record.start.own_address))
}

#[cfg(test)]
mod tests {
    use super::*;
    use swap_keys::*;

    const PROFILE: ChainProfile = ChainProfile {
        network: Network::Regtest,
        factory: Some([0xfa; 20]),
        ..ChainProfile::ARBITRUM_ONE
    };

    fn start() -> Start {
        let deal = Deal {
            network: Network::Regtest,
            omb_amount: 5000,
            omb_confirmations: 20,
            chain_id: ARBITRUM_ONE,
            factory: [0xfa; 20],
            asset: ETH,
            asset_amount: 1000,
            buyer: [1; 20],
            seller: [2; 20],
            t1_seconds: T1_SECONDS,
            t2_seconds: T2_SECONDS,
            buyer_nonce: [3; 32],
            seller_nonce: [4; 32],
        };
        Start {
            role: Role::Buyer,
            deal,
            times: *PROFILE.times(20).unwrap(),
            open_by: 100,
            from_height: 7,
            own_address: "own".into(),
            spend: SpendShare::generate().unwrap(),
            view: ViewShare::generate().unwrap(),
        }
    }

    fn open(journal: Journal) -> Engine {
        let limits = Limits {
            omb_per_swap: 5000,
            swaps: 1,
            confirmations: Vec::new(),
        };
        Engine::open(journal, PROFILE, limits, 50).unwrap()
    }

    fn agreed() -> Entry {
        let (public, view) = (
            SpendShare::generate().unwrap().public(),
            ViewShare::generate().unwrap(),
        );
        Entry::Agreed { public, view }
    }

    #[test]
    fn after_a_full_disk_the_engine_does_nothing_more() {
        let mut engine = open(Journal::in_memory().unwrap());
        let id = engine.begin(1, start(), Some(agreed())).unwrap();
        engine.journal.limit_size();
        let mut saved = 0;
        let error = loop {
            let raw = vec![7; 1000];
            let entry = Entry::Signed {
                call: Call::Open,
                nonce: 0,
                max_fee: 1,
                hash: [0; 32],
                raw,
            };
            match engine.save(id, 2, entry) {
                Ok(()) => saved += 1,
                Err(error) => break error,
            }
            assert!(saved < 1000);
        };
        assert!(matches!(error, EngineError::Journal(_)), "{error}");
        // From now on, it is not certain what is on the disk. So nothing works any more, not even something small.
        assert_eq!(engine.save(id, 3, Entry::Opened { at: 5 }), Err(error.clone()));
        assert_eq!(engine.cancel(id, 3), Err(error.clone()));
        assert_eq!(engine.begin(3, start(), None), Err(error));
        // After a new start, exactly what was saved is there.
        let engine = open(engine.into_journal());
        assert_eq!(engine.swap(id).unwrap().transactions().len(), saved);
        assert_eq!(engine.unfinished(), [id]);
    }

    #[test]
    fn every_entry_survives_a_new_start() {
        let share = || SpendShare::generate().unwrap();
        let (own, other) = (start(), share());
        let own_spend = *own.spend.to_bytes();
        let calls = [
            Call::Approve(0),
            Call::Approve(u128::MAX),
            Call::Open,
            Call::Refund,
            Call::Payout,
            Call::PayoutTo([5; 20]),
            Call::Deposit([9; 32]),
            Call::Force([9; 32]),
        ];
        let signed = calls.map(|call| Entry::Signed {
            call,
            nonce: u64::MAX,
            max_fee: u128::MAX,
            hash: [9; 32],
            raw: vec![1, 2, 3],
        });
        let recipient = [Entry::Recipient([4; 20]), Entry::Recipient([5; 20])];
        let mut engine = open(Journal::in_memory().unwrap());
        let keys = Entry::Agreed {
            public: other.public(),
            view: ViewShare::generate().unwrap(),
        };
        let id = engine.begin(1, own, Some(keys)).unwrap();
        for entry in recipient.into_iter().chain(signed).chain([
            Entry::Opened { at: 77 },
            Entry::Revealed(SpendShare::from_bytes(&other.to_bytes()).unwrap()),
            Entry::Collected { txid: [8; 32] },
            Entry::Finished(Outcome::Swapped),
        ]) {
            engine.save(id, 60, entry).unwrap();
        }
        let before = engine
            .swap(id)
            .map(|r| (r.escrow(), r.deal_id(), r.transactions().to_vec()))
            .unwrap();
        let engine = open(engine.into_journal());
        let record = engine.swap(id).unwrap();
        assert_eq!(
            (record.escrow(), record.deal_id(), record.transactions().to_vec()),
            before
        );
        assert_eq!(
            record.transactions().iter().map(|tx| tx.call).collect::<Vec<_>>(),
            calls
        );
        assert_eq!(record.transactions()[0].at, 60);
        assert_eq!(*record.start.spend.to_bytes(), own_spend);
        assert_eq!((record.start.from_height, record.start.open_by), (7, 100));
        assert_eq!(record.start.times, *PROFILE.times(20).unwrap());
        assert_eq!((record.opened_at, record.collected), (Some(77), Some([8; 32])));
        assert_eq!(record.recipient, Some([5; 20]), "the last one counts");
        assert_eq!(
            (record.revealed.is_some(), record.outcome()),
            (true, Some(Outcome::Swapped))
        );
        assert_eq!(engine.deadlines(id).unwrap().t1, 77 + u64::from(T1_SECONDS));
    }

    #[test]
    fn the_entries_about_an_omb_payment_survive_a_new_start() {
        let before = || {
            let payment = Entry::Payment(crate::chain::Payment {
                txid: [6; 32],
                data: vec![1, 2, 3],
            });
            vec![Entry::Opened { at: 77 }, payment, Entry::PaymentOut]
        };
        let what_is_known = |record: &Record| {
            (
                record.payment.clone(),
                record.payment_out,
                record.payment_impossible,
                record.delivered,
                record.outcome,
            )
        };
        for after in [
            vec![Entry::Delivered],
            vec![Entry::PaymentImpossible],
            vec![Entry::PaymentImpossible, Entry::Finished(Outcome::NothingPaid)],
        ] {
            let mut engine = open(Journal::in_memory().unwrap());
            let own = Start {
                role: Role::Seller,
                ..start()
            };
            let id = engine.begin(1, own, Some(agreed())).unwrap();
            let count = 5 + after.len();
            for entry in before().into_iter().chain(after) {
                engine.save(id, 60, entry).unwrap();
            }
            let known = what_is_known(engine.swap(id).unwrap());
            let engine = open(engine.into_journal());
            assert_eq!(what_is_known(engine.swap(id).unwrap()), known);
            assert_eq!(engine.journal.lines().unwrap().len(), count);
        }
    }

    #[test]
    fn entries_that_do_not_fit_are_refused() {
        let signed = |call| Entry::Signed {
            call,
            nonce: 0,
            max_fee: 1,
            hash: [0; 32],
            raw: Vec::new(),
        };
        let payment = || {
            Entry::Payment(crate::chain::Payment {
                txid: [0; 32],
                data: Vec::new(),
            })
        };
        let with = |role, entries: Vec<Entry>| {
            let mut record = Record::new(Start { role, ..start() }).unwrap();
            for entry in entries {
                record.apply(1, entry).unwrap();
            }
            record
        };
        let opened = || Entry::Opened { at: 5 };
        let paid = || vec![agreed(), opened(), payment(), Entry::PaymentOut];
        let given_up = || {
            let end = Entry::Finished(Outcome::Unpaid);
            vec![agreed(), opened(), signed(Call::Refund), end]
        };
        let cases: Vec<(Record, Entry)> = vec![
            (with(Role::Buyer, vec![]), opened()),
            (with(Role::Buyer, vec![]), signed(Call::Open)),
            (
                with(Role::Buyer, vec![]),
                Entry::Revealed(SpendShare::generate().unwrap()),
            ),
            (with(Role::Buyer, vec![agreed()]), agreed()),
            (with(Role::Buyer, vec![agreed()]), Entry::Start(Box::new(start()))),
            (with(Role::Buyer, vec![agreed()]), signed(Call::Claim)),
            (with(Role::Buyer, vec![agreed(), opened()]), payment()),
            (
                with(Role::Buyer, vec![agreed(), opened()]),
                Entry::Collected { txid: [0; 32] },
            ),
            (
                with(Role::Buyer, vec![agreed(), signed(Call::Refund)]),
                signed(Call::Ready),
            ),
            // Only an own transaction goes into the inbox on Ethereum, and only what is in there can be forced out.
            (with(Role::Buyer, vec![agreed()]), signed(Call::Deposit([0; 32]))),
            (
                with(Role::Buyer, vec![agreed(), signed(Call::Ready)]),
                signed(Call::Deposit([1; 32])),
            ),
            (
                with(Role::Buyer, vec![agreed(), signed(Call::Ready)]),
                signed(Call::Force([0; 32])),
            ),
            // A payment goes only to the address that the user has named last.
            (with(Role::Buyer, vec![agreed()]), signed(Call::PayoutTo([5; 20]))),
            (
                with(Role::Buyer, vec![agreed(), Entry::Recipient([4; 20])]),
                signed(Call::PayoutTo([5; 20])),
            ),
            (with(Role::Buyer, vec![agreed()]), Entry::Recipient([0; 20])),
            (
                with(Role::Buyer, vec![agreed(), opened()]),
                Entry::Revealed(SpendShare::generate().unwrap()),
            ),
            (
                with(Role::Buyer, vec![Entry::Finished(Outcome::NothingPaid)]),
                agreed(),
            ),
            // Only what was given up can go on, and nothing else happens to it before that.
            (
                with(Role::Buyer, vec![Entry::Finished(Outcome::NothingPaid)]),
                Entry::Resumed,
            ),
            (with(Role::Buyer, vec![agreed()]), Entry::Resumed),
            (with(Role::Buyer, given_up()), signed(Call::Payout)),
            (with(Role::Buyer, given_up()), Entry::Finished(Outcome::Returned)),
            (with(Role::Seller, vec![agreed()]), payment()),
            (with(Role::Seller, vec![agreed(), opened()]), Entry::PaymentOut),
            (with(Role::Seller, vec![agreed(), opened(), payment()]), payment()),
            (
                with(Role::Seller, vec![agreed(), opened(), payment()]),
                Entry::Delivered,
            ),
            (
                with(Role::Seller, vec![agreed(), opened(), payment()]),
                Entry::PaymentImpossible,
            ),
            (with(Role::Seller, paid()), Entry::PaymentOut),
            (with(Role::Seller, paid()), signed(Call::Claim)),
            (with(Role::Seller, paid()), signed(Call::Refund)),
            (with(Role::Seller, paid()), signed(Call::Ready)),
            (with(Role::Seller, paid()), signed(Call::Open)),
            (with(Role::Seller, paid()), signed(Call::Approve(1))),
            (with(Role::Seller, paid()), Entry::Finished(Outcome::NothingPaid)),
        ];
        for (number, (mut record, entry)) in cases.into_iter().enumerate() {
            assert!(record.apply(2, entry).is_err(), "case {number}");
        }
        let mut record = with(Role::Buyer, given_up());
        record.apply(2, Entry::Resumed).unwrap();
        record.apply(2, signed(Call::Payout)).unwrap();
        // What is on Ethereum is no transaction for the inbox.
        let mut record = with(Role::Buyer, vec![agreed(), signed(Call::Ready)]);
        let deposit = Entry::Signed {
            call: Call::Deposit([0; 32]),
            nonce: 0,
            max_fee: 1,
            hash: [1; 32],
            raw: Vec::new(),
        };
        record.apply(2, deposit).unwrap();
        assert!(record.apply(3, signed(Call::Deposit([1; 32]))).is_err());
        record.apply(3, signed(Call::Force([0; 32]))).unwrap();
        // When the OMB have been collected, the swap is over on the EVM chain.
        let (own, other) = (start(), SpendShare::generate().unwrap());
        let mut record = Record::new(own).unwrap();
        for entry in [
            Entry::Agreed {
                public: other.public(),
                view: ViewShare::generate().unwrap(),
            },
            Entry::Revealed(other),
            Entry::Collected { txid: [0; 32] },
        ] {
            record.apply(1, entry).unwrap();
        }
        for call in [Call::Open, Call::Refund, Call::Payout] {
            assert!(record.apply(2, signed(call)).is_err(), "{call}");
        }
        // An impossible payment is as good as none, and a delivered one cannot become impossible.
        let mut record = with(Role::Seller, paid());
        record.apply(2, Entry::PaymentImpossible).unwrap();
        assert!(record.apply(3, Entry::Delivered).is_err());
        record.apply(3, Entry::Finished(Outcome::NothingPaid)).unwrap();
        let mut record = with(Role::Seller, paid());
        record.apply(2, Entry::Delivered).unwrap();
        record.apply(3, signed(Call::Claim)).unwrap();
        assert!(record.apply(4, Entry::PaymentImpossible).is_err());
    }

    #[test]
    fn a_journal_of_another_chain_is_refused() {
        let mut engine = open(Journal::in_memory().unwrap());
        engine.begin(1, start(), None).unwrap();
        let other = ChainProfile {
            chain_id: 1,
            ..PROFILE
        };
        let limits = Limits {
            omb_per_swap: 1,
            swaps: 1,
            confirmations: Vec::new(),
        };
        let result = Engine::open(engine.into_journal(), other, limits, 50);
        assert_eq!(
            result.err(),
            Some(EngineError::Contradiction("the journal belongs to another chain"))
        );
    }
}
