// SPDX-License-Identifier: BSD-3-Clause
//! What is known about one swap.
//!
//! A [`Record`] is made from the entries of the journal and from nothing else. So the program knows the same after a
//! restart as before, whenever it was stopped. [`Record::apply`] is the only place that changes it, and refuses every
//! entry that does not fit what happened before.

use crate::chain::{Call, Payment};
use crate::codec::{BadBytes, Reader, Writer};
use crate::errand::ErrandRecord;
use crate::profile::Times;
use swap_keys::*;

/// The number of a swap or of an errand in the journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SwapId(pub u32);

/// How a swap ended for this side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Both payments changed hands.
    Swapped,
    /// This side has its own payment back.
    Returned,
    /// This side never paid.
    NothingPaid,
    /// The seller took the payment, and the agreed OMB never came. This can only happen to a buyer whose program did
    /// not run before T1.
    Lost,
    /// This side has claimed or refunded, but the payment never left the escrow, because the issuer of the token has
    /// frozen it or taken it away. The user has given up.
    Unpaid,
}

/// What one side knows when it makes its secrets. Everything else follows from this and the other side's keys.
pub(crate) struct Start {
    pub(crate) role: Role,
    pub(crate) deal: Deal,
    /// The times of the chain's profile when the swap began. A new version of the program cannot change them.
    pub(crate) times: Times,
    /// The escrow must be open by then.
    pub(crate) open_by: u64,
    /// The OMB payment cannot be in an earlier Ombre block.
    pub(crate) from_height: u64,
    /// This side's own Ombre address, for the OMB that come out of the swap.
    pub(crate) own_address: String,
    pub(crate) spend: SpendShare,
    pub(crate) view: ViewShare,
}

/// One line of the journal: a fact that must not be forgotten.
pub(crate) enum Entry {
    /// This side has made its secrets. It has not sent anything about them yet.
    Start(Box<Start>),
    /// The other side's keys have passed every check.
    Agreed { public: PublicShare, view: ViewShare },
    /// The escrow is open. If the chain undoes that and opens it again, there is a second entry.
    Opened { at: u64 },
    /// This side has signed a transaction. From now on it counts as public, and so does the secret in it.
    Signed {
        call: Call,
        nonce: u64,
        max_fee: u128,
        hash: Word,
        raw: Vec<u8>,
    },
    /// The wallet has made the OMB payment, but has not sent it.
    Payment(Payment),
    /// The OMB payment is about to be sent. From now on it may arrive.
    PaymentOut,
    /// The OMB payment can never arrive any more.
    PaymentImpossible,
    /// The OMB payment has the agreed confirmations.
    Delivered,
    /// The EVM chain has shown the other side's secret.
    Revealed(SpendShare),
    /// The OMB of the joint address are in this side's own wallet.
    Collected { txid: Word },
    /// The user wants a payment that failed to go to this address.
    Recipient(EvmAddress),
    /// Nothing is left to do.
    Finished(Outcome),
    /// The user takes up a swap again that was given up.
    Resumed,
    /// The user wants to do something apart from the swaps.
    Errand(Box<ErrandRecord>),
    /// The transaction of an errand is in a final block, or the user has cancelled it before there was one.
    ErrandDone { worked: bool },
}

/// A transaction that this side has signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedCall {
    /// What it does.
    pub call: Call,
    /// When it was signed.
    pub at: u64,
    /// Its number among the transactions of the account.
    pub nonce: u64,
    /// The highest price for one unit of gas.
    pub max_fee: u128,
    /// Its hash.
    pub hash: Word,
    /// Its bytes.
    pub raw: Vec<u8>,
}

/// What follows from the keys of both sides.
pub(crate) struct Agreed {
    pub(crate) terms: EscrowTerms,
    pub(crate) escrow: EvmAddress,
    pub(crate) joint: JointAccount,
    pub(crate) address: String,
}

/// Everything that is known about one swap.
pub struct Record {
    pub(crate) start: Start,
    pub(crate) deal_id: DealId,
    pub(crate) agreed: Option<Agreed>,
    pub(crate) opened_at: Option<u64>,
    pub(crate) signed: Vec<SignedCall>,
    pub(crate) payment: Option<Payment>,
    pub(crate) payment_out: bool,
    pub(crate) payment_impossible: bool,
    pub(crate) delivered: bool,
    pub(crate) revealed: Option<SpendShare>,
    pub(crate) collected: Option<Word>,
    pub(crate) recipient: Option<EvmAddress>,
    pub(crate) outcome: Option<Outcome>,
}

/// An entry that does not fit what happened before. The text says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WrongEntry(pub(crate) &'static str);

impl Record {
    pub(crate) fn new(start: Start) -> Result<Self, WrongEntry> {
        let deal_id = start.deal.id().map_err(|_| WrongEntry("the deal is not valid"))?;
        Ok(Self {
            start,
            deal_id,
            agreed: None,
            opened_at: None,
            signed: Vec::new(),
            payment: None,
            payment_out: false,
            payment_impossible: false,
            delivered: false,
            revealed: None,
            collected: None,
            recipient: None,
            outcome: None,
        })
    }

    /// Which side this is.
    pub fn role(&self) -> Role {
        self.start.role
    }

    /// What was agreed.
    pub fn deal(&self) -> &Deal {
        &self.start.deal
    }

    /// The identifier of the deal.
    pub fn deal_id(&self) -> DealId {
        self.deal_id
    }

    /// The address of the escrow, once both sides have exchanged their keys.
    pub fn escrow(&self) -> Option<EvmAddress> {
        self.agreed.as_ref().map(|agreed| agreed.escrow)
    }

    /// The Ombre address with the joint keys, once both sides have exchanged them.
    pub fn joint_address(&self) -> Option<&str> {
        self.agreed.as_ref().map(|agreed| agreed.address.as_str())
    }

    /// The transaction ID of the OMB payment, as soon as this side may have sent it.
    pub fn omb_payment(&self) -> Option<Word> {
        let payment = self.payment.as_ref().filter(|_| self.payment_out);
        payment.map(|payment| payment.txid)
    }

    /// The transactions that this side has signed, in order. Of those on the same chain, at most one with the same
    /// nonce can ever run.
    pub fn transactions(&self) -> &[SignedCall] {
        &self.signed
    }

    /// Where the user wants the payment to go, if it cannot go to this side's account. An earlier try can still have
    /// brought it there.
    pub fn recipient(&self) -> Option<EvmAddress> {
        self.recipient
    }

    /// How the swap ended, or `None` if it is still going on.
    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome
    }

    pub(crate) fn account(&self) -> EvmAddress {
        match self.start.role {
            Role::Buyer => self.start.deal.buyer,
            Role::Seller => self.start.deal.seller,
        }
    }

    /// Whether this side may still have to decide something that depends on Ombre's checkpoints: the seller before the
    /// payment, and the buyer until `ready` or a refund.
    pub(crate) fn needs_checkpoint(&self) -> bool {
        match self.role() {
            Role::Seller => !self.payment_out,
            Role::Buyer => {
                !self.has_signed(Call::Ready) && !self.has_signed(Call::Refund) && self.revealed.is_none()
            }
        }
    }

    /// Whether this side has signed such a transaction. A claim or refund then counts as public.
    pub(crate) fn has_signed(&self, call: Call) -> bool {
        self.signed.iter().any(|signed| signed.call == call)
    }

    /// Whether this side has signed the transaction with this hash for the chain of the swap.
    fn carries(&self, hash: Word) -> bool {
        self.signed
            .iter()
            .any(|signed| signed.hash == hash && !signed.call.is_on_ethereum())
    }

    /// Takes over one entry that was made at `time`, or refuses it and changes nothing.
    pub(crate) fn apply(&mut self, time: u64, entry: Entry) -> Result<(), WrongEntry> {
        let seller = self.start.role == Role::Seller;
        let refuse = |refused: bool, why| if refused { Err(WrongEntry(why)) } else { Ok(()) };
        let given_up = self.outcome == Some(Outcome::Unpaid) && matches!(entry, Entry::Resumed);
        refuse(self.outcome.is_some() && !given_up, "the swap is over")?;
        match entry {
            Entry::Start(_) => refuse(true, "the swap has begun already")?,
            Entry::Errand(_) | Entry::ErrandDone { .. } => refuse(true, "an errand is no part of a swap")?,
            Entry::Agreed { public, view } => {
                refuse(self.agreed.is_some(), "the keys are agreed already")?;
                self.agreed = Some(self.agree(&public, &view)?);
            }
            Entry::Opened { at } => {
                refuse(self.agreed.is_none(), "an escrow without agreed keys")?;
                self.opened_at = Some(at);
            }
            Entry::Signed {
                call,
                nonce,
                max_fee,
                hash,
                raw,
            } => {
                refuse(self.agreed.is_none(), "a transaction without agreed keys")?;
                let (own, why) = match call {
                    Call::Payout => (true, ""),
                    Call::PayoutTo(to) => (
                        self.recipient == Some(to),
                        "a payment to an address that nobody named",
                    ),
                    Call::Deposit(of) => (self.carries(of), "an unknown transaction for the inbox"),
                    Call::Force(of) => (
                        self.has_signed(Call::Deposit(of)),
                        "a transaction that is not in the inbox",
                    ),
                    Call::Claim => (seller && self.delivered, "a claim without a delivered payment"),
                    Call::Ready => (
                        !seller && !self.has_signed(Call::Refund),
                        "`ready` after a refund",
                    ),
                    Call::Approve(_) | Call::Open | Call::Refund => (!seller, "a call of the other side"),
                    Call::Errand => (false, "an errand is no part of a swap"),
                };
                refuse(!own, why)?;
                refuse(self.collected.is_some(), "a call after the OMB were collected")?;
                self.signed.push(SignedCall {
                    call,
                    at: time,
                    nonce,
                    max_fee,
                    hash,
                    raw,
                });
            }
            Entry::Payment(payment) => {
                refuse(
                    !seller || self.opened_at.is_none(),
                    "an OMB payment without an open escrow",
                )?;
                refuse(self.payment.is_some(), "a second OMB payment")?;
                self.payment = Some(payment);
            }
            Entry::PaymentOut => {
                refuse(
                    self.payment.is_none() || self.payment_out,
                    "no OMB payment to send",
                )?;
                self.payment_out = true;
            }
            Entry::PaymentImpossible => {
                refuse(
                    !self.payment_out || self.delivered,
                    "no OMB payment that could fail",
                )?;
                self.payment_impossible = true;
            }
            Entry::Delivered => {
                refuse(
                    !self.payment_out || self.payment_impossible,
                    "no OMB payment that could arrive",
                )?;
                self.delivered = true;
            }
            Entry::Revealed(share) => {
                let agreed = self
                    .agreed
                    .as_ref()
                    .ok_or(WrongEntry("a secret without agreed keys"))?;
                refuse(self.revealed.is_some(), "the secret is known already")?;
                let fits = agreed.joint.spend_key(&self.start.spend, &share).is_ok();
                refuse(!fits, "a published secret that does not fit")?;
                self.revealed = Some(share);
            }
            Entry::Collected { txid } => {
                refuse(
                    self.revealed.is_none(),
                    "OMB collected without the other side's secret",
                )?;
                self.collected = Some(txid);
            }
            Entry::Recipient(to) => {
                refuse(to == [0; 20], "a payment to nobody")?;
                self.recipient = Some(to);
            }
            Entry::Finished(outcome) => {
                let at_stake = self.payment_out && !self.payment_impossible;
                refuse(
                    at_stake && outcome == Outcome::NothingPaid,
                    "the OMB payment may still arrive",
                )?;
                let decided = self.has_signed(Call::Claim) || self.has_signed(Call::Refund);
                refuse(
                    !decided && outcome == Outcome::Unpaid,
                    "a payment that this side has not taken",
                )?;
                self.outcome = Some(outcome);
            }
            Entry::Resumed => {
                refuse(self.outcome.is_none(), "the swap is still going on")?;
                self.outcome = None;
            }
        }
        Ok(())
    }

    /// Puts the keys of both sides together.
    pub(crate) fn agree(&self, public: &PublicShare, view: &ViewShare) -> Result<Agreed, WrongEntry> {
        let own = self.start.spend.public();
        let (buyer, seller) = match self.start.role {
            Role::Buyer => (&own, public),
            Role::Seller => (public, &own),
        };
        let deal = &self.start.deal;
        let joint = JointAccount::new([buyer, seller], [&self.start.view, view])
            .map_err(|_| WrongEntry("the keys do not form a usable address"))?;
        let terms = EscrowTerms::new(deal, buyer, seller).map_err(|_| WrongEntry("the deal is not valid"))?;
        Ok(Agreed {
            escrow: terms.escrow(&deal.factory),
            address: joint.address(deal.network),
            terms,
            joint,
        })
    }
}

// ---------------------------------------------------------------------------------------------- As bytes

const NETWORKS: [Network; 4] = [
    Network::Mainnet,
    Network::Testnet,
    Network::Stagenet,
    Network::Regtest,
];
const OUTCOMES: [Outcome; 5] = [
    Outcome::Swapped,
    Outcome::Returned,
    Outcome::NothingPaid,
    Outcome::Lost,
    Outcome::Unpaid,
];

impl Entry {
    /// The kind of the entry and its content, as the journal stores them.
    pub(crate) fn encode(&self) -> (&'static str, Vec<u8>) {
        let new = Writer::default;
        match self {
            Self::Start(start) => start.encode(),
            Self::Agreed { public, view } => (
                "agreed",
                new().bytes(&public.to_bytes()).bytes(&*view.to_bytes()).end(),
            ),
            Self::Opened { at } => ("opened", new().u64(*at).end()),
            Self::Signed {
                call,
                nonce,
                max_fee,
                hash,
                raw,
            } => {
                let call = match call {
                    Call::Approve(amount) => new().u8(1).u128(*amount),
                    Call::Open => new().u8(2),
                    Call::Ready => new().u8(3),
                    Call::Claim => new().u8(4),
                    Call::Refund => new().u8(5),
                    Call::Payout => new().u8(6),
                    Call::PayoutTo(to) => new().u8(7).bytes(to),
                    Call::Deposit(of) => new().u8(8).bytes(of),
                    Call::Force(of) => new().u8(9).bytes(of),
                    Call::Errand => new().u8(10),
                };
                let content = call.u64(*nonce).u128(*max_fee).bytes(hash).long(raw);
                ("signed", content.end())
            }
            Self::Payment(payment) => ("payment", new().bytes(&payment.txid).long(&payment.data).end()),
            Self::PaymentOut => ("payment out", Vec::new()),
            Self::PaymentImpossible => ("payment impossible", Vec::new()),
            Self::Delivered => ("delivered", Vec::new()),
            Self::Revealed(share) => ("revealed", share.to_bytes().to_vec()),
            Self::Collected { txid } => ("collected", txid.to_vec()),
            Self::Recipient(to) => ("recipient", to.to_vec()),
            Self::Finished(outcome) => {
                let code = OUTCOMES.iter().take_while(|other| *other != outcome).count();
                ("finished", new().u32(code as u32).end())
            }
            Self::Resumed => ("resumed", Vec::new()),
            Self::Errand(errand) => errand.encode(),
            Self::ErrandDone { worked } => ("errand done", new().u8((*worked).into()).end()),
        }
    }

    pub(crate) fn decode(kind: &str, content: &[u8]) -> Result<Self, BadBytes> {
        let mut r = Reader::new(content);
        let entry = match kind {
            "start" => Self::Start(Box::new(Start::decode(&mut r)?)),
            "agreed" => Self::Agreed {
                public: PublicShare::from_bytes(&r.bytes()?).map_err(|_| BadBytes)?,
                view: ViewShare::from_bytes(&r.bytes()?).map_err(|_| BadBytes)?,
            },
            "opened" => Self::Opened { at: r.u64()? },
            "signed" => {
                let call = match r.u8()? {
                    1 => Call::Approve(r.u128()?),
                    2 => Call::Open,
                    3 => Call::Ready,
                    4 => Call::Claim,
                    5 => Call::Refund,
                    6 => Call::Payout,
                    7 => Call::PayoutTo(r.bytes()?),
                    8 => Call::Deposit(r.bytes()?),
                    9 => Call::Force(r.bytes()?),
                    10 => Call::Errand,
                    _ => return Err(BadBytes),
                };
                let (nonce, max_fee, hash) = (r.u64()?, r.u128()?, r.bytes()?);
                Self::Signed {
                    call,
                    nonce,
                    max_fee,
                    hash,
                    raw: r.long()?.to_vec(),
                }
            }
            "payment" => Self::Payment(Payment {
                txid: r.bytes()?,
                data: r.long()?.to_vec(),
            }),
            "payment out" => Self::PaymentOut,
            "payment impossible" => Self::PaymentImpossible,
            "delivered" => Self::Delivered,
            "revealed" => Self::Revealed(SpendShare::from_bytes(&r.bytes()?).map_err(|_| BadBytes)?),
            "collected" => Self::Collected { txid: r.bytes()? },
            "recipient" => Self::Recipient(r.bytes()?),
            "finished" => Self::Finished(*OUTCOMES.get(r.u32()? as usize).ok_or(BadBytes)?),
            "resumed" => Self::Resumed,
            "errand" => Self::Errand(Box::new(ErrandRecord::decode(&mut r)?)),
            "errand done" => Self::ErrandDone {
                worked: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(BadBytes),
                },
            },
            _ => return Err(BadBytes),
        };
        r.end()?;
        Ok(entry)
    }
}

impl Start {
    /// Like [`Entry::encode`].
    pub(crate) fn encode(&self) -> (&'static str, Vec<u8>) {
        let (deal, times) = (&self.deal, &self.times);
        let content = Writer::default()
            .u8(role_code(self.role))
            .long(deal.network.nettype().as_bytes())
            .u64(deal.omb_amount)
            .u32(deal.omb_confirmations)
            .u64(deal.chain_id)
            .bytes(&deal.factory)
            .bytes(&deal.asset)
            .u128(deal.asset_amount)
            .bytes(&deal.buyer)
            .bytes(&deal.seller)
            .u32(deal.t1_seconds)
            .u32(deal.t2_seconds)
            .bytes(&deal.buyer_nonce)
            .bytes(&deal.seller_nonce)
            .u64(times.pay)
            .u64(times.missing)
            .u64(times.decide)
            .u64(self.open_by)
            .u64(self.from_height)
            .long(self.own_address.as_bytes())
            .bytes(&*self.spend.to_bytes())
            .bytes(&*self.view.to_bytes())
            .end();
        ("start", content)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, BadBytes> {
        let role = role_from(r.u8()?)?;
        let nettype = r.text()?;
        let network = NETWORKS.into_iter().find(|network| network.nettype() == nettype);
        let deal = Deal {
            network: network.ok_or(BadBytes)?,
            omb_amount: r.u64()?,
            omb_confirmations: r.u32()?,
            chain_id: r.u64()?,
            factory: r.bytes()?,
            asset: r.bytes()?,
            asset_amount: r.u128()?,
            buyer: r.bytes()?,
            seller: r.bytes()?,
            t1_seconds: r.u32()?,
            t2_seconds: r.u32()?,
            buyer_nonce: r.bytes()?,
            seller_nonce: r.bytes()?,
        };
        let times = Times {
            confirmations: deal.omb_confirmations,
            pay: r.u64()?,
            missing: r.u64()?,
            decide: r.u64()?,
            t1: deal.t1_seconds,
            t2: deal.t2_seconds,
        };
        Ok(Self {
            role,
            deal,
            times,
            open_by: r.u64()?,
            from_height: r.u64()?,
            own_address: r.text()?,
            spend: SpendShare::from_bytes(&r.bytes()?).map_err(|_| BadBytes)?,
            view: ViewShare::from_bytes(&r.bytes()?).map_err(|_| BadBytes)?,
        })
    }
}

/// The number of a role, as in the proofs of the protocol.
pub(crate) fn role_code(role: Role) -> u8 {
    match role {
        Role::Buyer => 1,
        Role::Seller => 2,
    }
}

pub(crate) fn role_from(code: u8) -> Result<Role, BadBytes> {
    match code {
        1 => Ok(Role::Buyer),
        2 => Ok(Role::Seller),
        _ => Err(BadBytes),
    }
}
