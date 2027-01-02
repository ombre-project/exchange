// SPDX-License-Identifier: BSD-3-Clause
//! Decides what one side does next. This is section 7 of `docs/protocol.md` with the rules of sections 6 and 9.
//!
//! [`next`] only computes. It gets what is known about the swap and what the chains show now, and gives one step. The
//! engine saves that step or does it, and then asks again. So it does not matter when the program was stopped.

use crate::chain::{Call, EscrowState, EthereumView, EvmView, Incoming, Ombre, Snapshot};
use crate::profile::{ChainProfile, ETH, Times};
use crate::record::{Agreed, Entry, Outcome, Record};
use core::fmt;
use swap_keys::{EvmAddress, Role, SpendShare, Word};

/// The buyer waits this long after T2 for OMB that the seller owes, before the swap counts as lost.
const DAY: u64 = 24 * 3600;

/// Ombre's checkpoint signers decide on every fifth block, a few minutes after it. If the last one that they have made
/// final has more blocks on top than this, they are not at work.
const MOST_ON_TOP: u64 = 30;

/// The agreed OMB payment, as this side's own node shows it. Each state is better than the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Arrival {
    /// Nothing that is the agreed payment.
    Missing,
    /// The payment is on its way, but in no block.
    Pool,
    /// It is in a block, with too few confirmations.
    Block,
    /// It has the agreed confirmations. But if many blocks are rewritten, it can still disappear.
    Confirmed,
    /// It has them, and a signed checkpoint covers it. Nobody can undo it any more.
    Final,
}

/// What is certain about Ombre's blocks, whatever happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fixed {
    /// The checkpoint signers have made this block final, and all blocks before it.
    UpTo(u64),
    /// The network has no such signers. There, the confirmations must be enough.
    NoSigners,
    /// Nobody knows it now, or it does not matter.
    Unknown,
}

impl Fixed {
    /// Asks this side's own node.
    pub(crate) fn ask(ombre: &mut dyn Ombre) -> Self {
        match ombre.fixed() {
            Ok(Some(height)) => Self::UpTo(height),
            Ok(None) => Self::NoSigners,
            Err(_) => Self::Unknown,
        }
    }

    fn covers(self, block: u64) -> bool {
        match self {
            Self::UpTo(height) => block <= height,
            Self::NoSigners => true,
            Self::Unknown => false,
        }
    }

    /// Whether a payment that is sent now will be final in time: the signers are at work, on a chain with so many blocks.
    pub(crate) fn keeps_up(self, blocks: u64) -> bool {
        self.covers(blocks.saturating_sub(1 + MOST_ON_TOP))
    }
}

/// What this side's own node shows at the joint address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OmbView {
    pub(crate) arrival: Arrival,
    /// Whether nothing at all has arrived, not even a wrong payment.
    pub(crate) empty: bool,
    /// Whether a block holds something that could be collected.
    pub(crate) in_a_block: bool,
    /// Whether a payment that is sent now will be final in time.
    pub(crate) in_time: bool,
}

impl OmbView {
    /// Judges what has arrived. Only one output of exactly the agreed amount counts, which can be spent at once and
    /// was not newly mined.
    pub(crate) fn new(
        incoming: &[Incoming],
        amount: u64,
        confirmations: u32,
        fixed: Fixed,
        in_time: bool,
    ) -> Self {
        let agreed = |i: &&Incoming| i.amount == amount && i.unlock_time == 0 && !i.coinbase;
        let places = incoming.iter().filter(agreed).map(|i| i.block);
        let arrival = match places.max_by_key(|block| block.map(|block| block.blocks_after)) {
            None => Arrival::Missing,
            Some(None) => Arrival::Pool,
            Some(Some(block)) if block.blocks_after < confirmations => Arrival::Block,
            Some(Some(block)) if !fixed.covers(block.height) => Arrival::Confirmed,
            Some(Some(_)) => Arrival::Final,
        };
        Self {
            arrival,
            empty: incoming.is_empty(),
            in_a_block: incoming.iter().any(|i| i.block.is_some()),
            in_time,
        }
    }
}

/// What is visible from outside at one moment.
#[derive(Clone, Debug)]
pub(crate) struct View {
    /// The time by the clock of this computer.
    pub(crate) clock: u64,
    /// `None` if the node gives no answer.
    pub(crate) evm: Option<EvmView>,
    /// `None` if the node gives no answer, or if it is not synchronized.
    pub(crate) omb: Option<OmbView>,
}

/// What the program waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// For the other side's keys.
    Keys,
    /// For the node of the EVM chain.
    EvmNode,
    /// For this side's own Ombre node.
    OmbreNode,
    /// For a block with this transaction.
    Transaction(Call),
    /// This transaction ran without the effect that it should have. The next try comes later.
    NextTry(Call),
    /// For the clocks of the chain and of this computer to agree.
    Clock,
    /// This side's account does not have the agreed payment.
    Funds,
    /// This side's account does not have enough ETH for the fees.
    Fees,
    /// The account that pays on Ethereum does not have enough ETH.
    EthereumFees,
    /// Another OMB payment of this wallet is not in a block yet.
    Wallet,
    /// For the escrow to be opened.
    Opening,
    /// Until nobody can undo the last block any more.
    Final,
    /// For the OMB payment.
    Omb,
    /// For the confirmations of the OMB payment.
    Confirmations,
    /// For a signed checkpoint of Ombre. It must cover the OMB payment, or show that the signers are at work.
    Checkpoint,
    /// For the chain to make blocks again.
    Chain,
    /// The seller waits for the buyer's `ready`, or for T1.
    Ready,
    /// The buyer waits for the seller's claim, or for T2.
    Claim,
    /// The seller waits for the buyer's refund.
    Refund,
    /// For the confirmations of the OMB in this side's own wallet.
    Collecting,
    /// The contract that opens escrows is not on the chain.
    Factory,
    /// The escrow cannot pay: it is empty, or the issuer of the token has frozen it.
    Frozen,
}

impl fmt::Display for Waiting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Transaction(call) => return write!(f, "for a block with `{call}`"),
            Self::NextTry(call) => return write!(f, "before the next try, because `{call}` had no effect"),
            Self::Keys => "for the other side's keys",
            Self::EvmNode => "for the node of the EVM chain",
            Self::OmbreNode => "for the Ombre node",
            Self::Clock => "because the clocks of the chain and of this computer differ",
            Self::Funds => "because the account does not have the agreed payment",
            Self::Fees => "because the account does not have enough ETH for the fees",
            Self::EthereumFees => "because the account that pays on Ethereum does not have enough ETH",
            Self::Wallet => "until another OMB payment is in a block",
            Self::Opening => "for the escrow to be opened",
            Self::Final => "until the last step is final",
            Self::Omb => "for the OMB payment",
            Self::Confirmations => "for the confirmations of the OMB payment",
            Self::Checkpoint => "for a signed checkpoint of Ombre",
            Self::Chain => "for the EVM chain to make blocks again",
            Self::Ready => "for the buyer's confirmation, or for T1",
            Self::Claim => "for the seller's claim, or for T2",
            Self::Refund => "for the buyer's refund",
            Self::Collecting => "until the OMB are safely in the wallet",
            Self::Factory => "because the contract that opens escrows is not on the chain",
            Self::Frozen => {
                "because the escrow cannot pay: it is empty, or the issuer of the token has frozen it"
            }
        };
        f.write_str(text)
    }
}

/// One step.
pub(crate) enum Next {
    Wait(Waiting),
    /// Save this. It is a decision, or something that the chains have shown.
    Save(Entry),
    /// Bring this transaction into a block: by sending it to the chain, through Ethereum, or both. If it is to take the
    /// way through Ethereum, that is safe until the given moment.
    Send {
        call: Call,
        directly: bool,
        through_ethereum: Option<u64>,
    },
    /// Let the wallet make the OMB payment, and save it.
    MakePayment,
    /// Send the OMB of the joint address to this side's own wallet.
    Collect,
}

/// The moments that matter, in seconds since 1970. Section 6 of `docs/protocol.md` explains them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadlines {
    /// The seller sends the OMB no later than this.
    pub pay: u64,
    /// From here on, the buyer refunds if there is no payment.
    pub missing: u64,
    /// From here on, the buyer refunds if the payment is not confirmed.
    pub decide: u64,
    /// Until here, the buyer's transactions can still be forced in through Ethereum before T1.
    pub buyer_safe: u64,
    /// From here to T1, the buyer does not refund any more if the OMB are in a block.
    pub buyer_last: u64,
    /// T1
    pub t1: u64,
    /// Until here, the seller's claim can still be forced in through Ethereum before T2.
    pub seller_safe: u64,
    /// The seller sends no claim after this.
    pub seller_last: u64,
    /// T2
    pub t2: u64,
}

impl Deadlines {
    /// The moments for an escrow that opened at `opened_at`.
    pub fn new(opened_at: u64, times: &Times, profile: &ChainProfile) -> Self {
        let after = |seconds| opened_at.saturating_add(seconds);
        let (t1, t2) = (after(times.t1.into()), after(times.t2.into()));
        Self {
            pay: after(times.pay),
            missing: after(times.missing),
            decide: after(times.decide),
            buyer_safe: t1.saturating_sub(profile.through_ethereum),
            buyer_last: t1.saturating_sub(profile.outage),
            t1,
            seller_safe: t2.saturating_sub(profile.through_ethereum),
            seller_last: t2.saturating_sub(profile.outage),
            t2,
        }
    }
}

/// Who can take the payment, by the table in section 5 of `docs/protocol.md`. The contract must say the same.
pub fn turn(state: EscrowState, seconds_since_opening: u64, t1: u32, t2: u32) -> Option<Role> {
    match state {
        EscrowState::None | EscrowState::Claimed | EscrowState::Refunded => None,
        _ if seconds_since_opening >= t2.into() => Some(Role::Buyer),
        EscrowState::Ready => Some(Role::Seller),
        EscrowState::Open if seconds_since_opening >= t1.into() => Some(Role::Seller),
        EscrowState::Open => Some(Role::Buyer),
    }
}

/// Everything that the two sides' decisions need.
struct Situation<'a> {
    record: &'a Record,
    agreed: &'a Agreed,
    evm: &'a EvmView,
    omb: Option<OmbView>,
    profile: &'a ChainProfile,
    /// The time of this computer.
    clock: u64,
    /// The later one of the two clocks. Deadlines go by it.
    now: u64,
    /// The time in the real world. The ways through Ethereum go by it, because their time already includes that the
    /// chain's clock may run ahead.
    real_time: u64,
}

/// The next step of this side.
pub(crate) fn next(record: &Record, view: &View, profile: &ChainProfile) -> Next {
    let Some(agreed) = &record.agreed else {
        // The other side has not sent its keys in time, so there will be no swap.
        let over = view.clock > record.start.open_by;
        return if over {
            finish(Outcome::NothingPaid)
        } else {
            Next::Wait(Waiting::Keys)
        };
    };

    // With both halves of the key, the OMB belong to this side. Nothing else matters any more.
    let arrived = view.omb.is_some_and(|omb| omb.arrival >= Arrival::Block);
    if record.collected.is_some() {
        return match (record.role(), view.omb) {
            (_, None) => Next::Wait(Waiting::OmbreNode),
            (Role::Seller, _) => finish(Outcome::Returned),
            (Role::Buyer, _) => finish(if arrived { Outcome::Swapped } else { Outcome::Lost }),
        };
    }
    if record.revealed.is_some() && arrived {
        return Next::Collect;
    }

    let Some(evm) = &view.evm else {
        return Next::Wait(Waiting::EvmNode);
    };
    let latest = &evm.latest;
    if latest.state != EscrowState::None && record.opened_at != Some(latest.opened_at) {
        return Next::Save(Entry::Opened { at: latest.opened_at });
    }
    let situation = Situation {
        record,
        agreed,
        evm,
        omb: view.omb,
        profile,
        clock: view.clock,
        now: view.clock.max(latest.time),
        real_time: evm.real_time(view.clock),
    };
    match record.role() {
        Role::Buyer => situation.buyer(),
        Role::Seller => situation.seller(),
    }
}

fn finish(outcome: Outcome) -> Next {
    Next::Save(Entry::Finished(outcome))
}

impl Situation<'_> {
    fn deadlines(&self) -> Deadlines {
        Deadlines::new(self.evm.latest.opened_at, &self.record.start.times, self.profile)
    }

    fn arrival(&self) -> Option<Arrival> {
        self.omb.map(|omb| omb.arrival)
    }

    /// Why nobody should pay now. Without the checkpoints, the buyer could not confirm the OMB in time.
    fn ombre_is_not_ready(&self) -> Option<Waiting> {
        match self.omb {
            None => Some(Waiting::OmbreNode),
            Some(omb) if !omb.in_time => Some(Waiting::Checkpoint),
            Some(_) => None,
        }
    }

    /// Whether this moment has passed for good. A sequencer can undo blocks that are not final, and can date new ones
    /// up to a day back. So only the chain's final clock counts. Ethereum's clock takes its place while the chain makes
    /// no blocks at all: the next one, made by a transaction from Ethereum, cannot be dated before that.
    fn has_passed(&self, moment: u64) -> bool {
        let by_ethereum = self
            .evm
            .ethereum
            .as_ref()
            .is_some_and(|ethereum| ethereum.time >= moment);
        self.evm.fixed.time >= moment || (self.evm.alive == Some(false) && by_ethereum)
    }

    /// The way through Ethereum, if there is one and it is not later than `until`. It is safe until `safe`. The account
    /// there must have enough ETH before a transaction relies on this way. Once it is signed, it has to get in anyway.
    fn through_ethereum(&self, call: Call, safe: u64, until: u64) -> Option<u64> {
        let enough =
            |ethereum: &EthereumView| ethereum.eth >= self.profile.passage_reserve(ethereum.gas_price);
        let ethereum = self.evm.ethereum.as_ref()?;
        let possible = self.record.has_signed(call) || enough(ethereum);
        (possible && self.real_time <= until).then_some(safe)
    }

    /// Sends a transaction in every possible way. It can do no harm if it is late.
    fn send(&self, call: Call, safe: u64, until: u64) -> Next {
        Next::Send {
            call,
            directly: true,
            through_ethereum: self.through_ethereum(call, safe, until),
        }
    }

    /// The payment has been decided. It must also leave the escrow, and both must be final.
    fn settle(&self, outcome: Outcome) -> Next {
        let (latest, fixed) = (&self.evm.latest, &self.evm.fixed);
        if !latest.paid_out && latest.balance == 0 {
            Next::Wait(Waiting::Frozen) // nothing is there that another try could send
        } else if !latest.paid_out {
            let call = self.record.recipient.map_or(Call::Payout, Call::PayoutTo);
            self.send(call, u64::MAX, u64::MAX)
        } else if fixed.state == latest.state && fixed.paid_out {
            finish(outcome)
        } else {
            Next::Wait(Waiting::Final)
        }
    }

    // ------------------------------------------------------------------------------------------ The buyer

    fn buyer(&self) -> Next {
        let (latest, fixed) = (&self.evm.latest, &self.evm.fixed);
        match latest.state {
            EscrowState::None => self.open(),
            EscrowState::Open | EscrowState::Ready => self.ready_or_refund(),
            EscrowState::Refunded => self.settle(Outcome::Returned),
            EscrowState::Claimed => match (&self.record.revealed, latest.secret) {
                (None, Some(secret)) => reveal(&secret),
                (None, None) => Next::Wait(Waiting::EvmNode),
                // The seller has taken the payment, and the agreed OMB are not there. Something else may be.
                (Some(_), _) => {
                    let over =
                        fixed.state == latest.state && fixed.time >= self.deadlines().t2.saturating_add(DAY);
                    match self.omb {
                        Some(_) if over => finish(Outcome::Lost),
                        Some(omb) if omb.in_a_block => Next::Collect,
                        _ => Next::Wait(Waiting::Omb),
                    }
                }
            },
        }
    }

    /// Step 3: the buyer pays into the escrow. The contract refuses that after `open_by`.
    fn open(&self) -> Next {
        let (evm, terms, open_by) = (self.evm, &self.agreed.terms, self.record.start.open_by);
        // All later blocks are at least as late as this one, so nothing can open the escrow any more.
        if evm.fixed.time > open_by {
            return finish(Outcome::NothingPaid);
        }
        if !self.record.has_signed(Call::Open) {
            if self.now.saturating_add(self.profile.open_margin) > open_by {
                return finish(Outcome::NothingPaid);
            }
            if let Some(problem) = self.ombre_is_not_ready() {
                return Next::Wait(problem);
            }
            if evm.alive != Some(true) || self.clock.abs_diff(evm.latest.time) > self.profile.clock_tolerance
            {
                return Next::Wait(Waiting::Clock);
            }
            // The approvals may have been paid already.
            if let Err(problem) = can_pay(Role::Buyer, &terms.asset, terms.amount, false, evm, self.profile) {
                return Next::Wait(problem);
            }
        } else if self.now > open_by {
            return Next::Wait(Waiting::Final);
        }
        if !evm.fixed.factory {
            return Next::Wait(Waiting::Factory);
        }
        let directly = |call| Next::Send {
            call,
            directly: true,
            through_ethereum: None,
        };
        if terms.asset != ETH && evm.allowance < terms.amount {
            let from_zero = self
                .profile
                .asset(&terms.asset)
                .is_some_and(|asset| asset.approve_from_zero);
            let reset = from_zero && evm.allowance != 0;
            return directly(Call::Approve(if reset { 0 } else { terms.amount }));
        }
        directly(Call::Open)
    }

    /// Step 5: the buyer confirms the OMB payment, or takes the own payment back.
    fn ready_or_refund(&self) -> Next {
        let (evm, d) = (self.evm, self.deadlines());

        // From T2 on, it is the buyer's turn for good.
        if self.has_passed(d.t2) {
            return self.send(Call::Refund, u64::MAX, u64::MAX);
        }
        if evm.latest.turn != Some(Role::Buyer) || evm.latest.time >= d.t1 {
            return Next::Wait(Waiting::Claim);
        }

        // Before T1, the buyer signs only one of the two and stays with it. If a refund made `a` public and `ready` got
        // into a block all the same, the seller could take the payment and the OMB. `ready` itself contains no secret,
        // so it is never too late to try.
        let refunding = self.record.has_signed(Call::Refund);
        let confirming = self.record.has_signed(Call::Ready);
        if confirming || (self.arrival() == Some(Arrival::Final) && !refunding) {
            return self.send(Call::Ready, d.buyer_safe, d.t1);
        }
        let give_up = match self.arrival() {
            _ if refunding => true,
            Some(Arrival::Missing) => self.now >= d.missing,
            Some(Arrival::Pool) | None => self.now >= d.decide,
            // If the refund came too late, the seller would have both halves of the key. Waiting is better then.
            Some(Arrival::Block | Arrival::Confirmed | Arrival::Final) => {
                self.now >= d.decide && self.now < d.buyer_last
            }
        };
        if !give_up {
            return Next::Wait(match self.arrival() {
                None => Waiting::OmbreNode,
                Some(Arrival::Missing) => Waiting::Omb,
                Some(Arrival::Pool | Arrival::Block) => Waiting::Confirmations,
                Some(Arrival::Confirmed | Arrival::Final) => Waiting::Checkpoint,
            });
        }
        // As long as nothing has arrived, `a` is worth nothing. And once it is out, holding back protects nothing.
        let harmless = self.omb.is_some_and(|omb| omb.empty);
        let directly = evm.alive == Some(true) || harmless;
        let until = if harmless || refunding { d.t1 } else { d.buyer_safe };
        let through_ethereum = self.through_ethereum(Call::Refund, d.buyer_safe, until);
        if directly || through_ethereum.is_some() {
            Next::Send {
                call: Call::Refund,
                directly,
                through_ethereum,
            }
        } else {
            Next::Wait(Waiting::Chain)
        }
    }

    // ------------------------------------------------------------------------------------------ The seller

    fn seller(&self) -> Next {
        let (latest, fixed) = (&self.evm.latest, &self.evm.fixed);
        if self.record.payment_impossible {
            return finish(Outcome::NothingPaid);
        }
        if self.record.revealed.is_some() {
            return Next::Wait(Waiting::Omb);
        }
        match latest.state {
            EscrowState::None if self.record.payment_out => Next::Wait(Waiting::Opening),
            EscrowState::None if fixed.time > self.record.start.open_by => finish(Outcome::NothingPaid),
            EscrowState::None => Next::Wait(Waiting::Opening),
            EscrowState::Open | EscrowState::Ready if self.record.payment_out => self.claim(),
            EscrowState::Open | EscrowState::Ready => self.pay(),
            EscrowState::Claimed => self.settle(Outcome::Swapped),
            EscrowState::Refunded if self.record.payment_out => match latest.secret {
                Some(secret) => reveal(&secret),
                None => Next::Wait(Waiting::EvmNode),
            },
            EscrowState::Refunded => finish(Outcome::NothingPaid),
        }
    }

    /// Step 4: the seller checks the escrow and sends the OMB.
    fn pay(&self) -> Next {
        let (evm, agreed) = (self.evm, self.agreed);
        let too_late = self.now > self.deadlines().pay || evm.latest.opened_at > self.record.start.open_by;
        // A buyer who confirms a payment that nobody has made is mistaken. Nothing is paid then, and nothing taken.
        if too_late || evm.latest.state == EscrowState::Ready {
            return finish(Outcome::NothingPaid);
        }
        // The factory itself says that it has opened this escrow with these terms, and nobody can undo that any more.
        // More than the agreed amount is fine, because everybody can send something there.
        let expected = Some((agreed.escrow, agreed.terms.clone()));
        let paid = |s: &Snapshot| {
            s.state == EscrowState::Open && s.opening == expected && s.balance >= agreed.terms.amount
        };
        if !paid(&evm.fixed) || !paid(&evm.latest) {
            return Next::Wait(Waiting::Final);
        }
        if !evm.payable {
            return Next::Wait(Waiting::Frozen);
        }
        if evm.alive != Some(true) {
            return Next::Wait(Waiting::Chain);
        }
        if let Some(problem) = self.ombre_is_not_ready() {
            return Next::Wait(problem);
        }
        if let Err(problem) = can_pay(Role::Seller, &ETH, 0, false, evm, self.profile) {
            return Next::Wait(problem);
        }
        match self.record.payment {
            None => Next::MakePayment,
            Some(_) => Next::Save(Entry::PaymentOut),
        }
    }

    /// Step 6: the seller takes the payment, as soon as it is the seller's turn and nobody can undo that any more.
    fn claim(&self) -> Next {
        let (evm, d) = (self.evm, self.deadlines());
        if !self.record.delivered {
            // The seller knows better than any checkpoint that these coins are not spent anywhere else.
            return match self.arrival() {
                Some(Arrival::Confirmed | Arrival::Final) => Next::Save(Entry::Delivered),
                Some(_) => Next::Wait(Waiting::Confirmations),
                None => Next::Wait(Waiting::OmbreNode),
            };
        }
        if evm.latest.time >= d.t2 {
            return Next::Wait(Waiting::Refund);
        }
        // A claim that comes too early or too late is worse than none. But once `b` is out, holding back protects
        // nothing.
        let claiming = self.record.has_signed(Call::Claim);
        let in_time = claiming || self.now <= d.seller_last;
        // A claim also publishes `b` if the escrow cannot pay. Then the seller would get nothing for the OMB. Without a
        // claim, the buyer's refund after T2 brings them back.
        let pays = claiming || (evm.payable && evm.latest.balance >= self.agreed.terms.amount);
        if pays && (claiming || evm.fixed.state == EscrowState::Ready || self.has_passed(d.t1)) {
            let directly = in_time && evm.alive == Some(true);
            let until = if claiming { d.t2 } else { d.seller_safe };
            let through_ethereum = self.through_ethereum(Call::Claim, d.seller_safe, until);
            if directly || through_ethereum.is_some() {
                return Next::Send {
                    call: Call::Claim,
                    directly,
                    through_ethereum,
                };
            }
        }
        Next::Wait(match evm.latest.turn {
            _ if !in_time => Waiting::Refund,
            _ if !pays => Waiting::Frozen,
            _ if evm.alive != Some(true) => Waiting::Chain,
            Some(Role::Seller) => Waiting::Final,
            _ => Waiting::Ready,
        })
    }
}

/// Whether this side has taken the payment, and it has not left the escrow. Nobody can undo that any more.
pub(crate) fn is_unpaid(role: Role, evm: &EvmView) -> bool {
    let taken = match role {
        Role::Buyer => EscrowState::Refunded,
        Role::Seller => EscrowState::Claimed,
    };
    [&evm.latest, &evm.fixed]
        .iter()
        .all(|snapshot| snapshot.state == taken && !snapshot.paid_out)
}

/// Whether an account has the ETH for all fees of a swap, with or without the approvals of a token, and on the buyer's
/// side the payment.
pub(crate) fn can_pay(
    role: Role,
    asset: &EvmAddress,
    amount: u128,
    approvals: bool,
    evm: &EvmView,
    profile: &ChainProfile,
) -> Result<(), Waiting> {
    let fees = profile.fee_reserve(role, approvals, evm.gas_price, evm.data_gas);
    let (eth, tokens) = match role {
        Role::Seller => (fees, 0),
        Role::Buyer if *asset == ETH => (fees.saturating_add(amount), 0),
        Role::Buyer => (fees, amount),
    };
    if evm.eth < eth {
        Err(Waiting::Fees)
    } else if evm.asset < tokens {
        Err(Waiting::Funds)
    } else {
        Ok(())
    }
}

/// Keeps the secret that the other side has published.
fn reveal(secret: &Word) -> Next {
    match SpendShare::from_evm_word(secret) {
        Ok(share) => Next::Save(Entry::Revealed(share)),
        Err(_) => Next::Wait(Waiting::EvmNode),
    }
}

#[cfg(test)]
mod tests;
