// SPDX-License-Identifier: BSD-3-Clause
//! The talk in which two programs agree on a swap.
//!
//! A [`Talk`] belongs to one connection and lives in memory only. Nothing is paid before it is over, so it ends at once
//! if anything is not as expected. After it, the two programs send each other nothing any more: the rest happens on the
//! two chains. So nobody can disturb a swap with a message.

use crate::chain::{Chains, NoAnswer, Place};
use crate::decide::{Fixed, Waiting, can_pay};
use crate::engine::{Engine, EngineError, check_ombre};
use crate::message::{Body, Keys, Message, Trade, message_hash};
use crate::profile::ETH;
use crate::record::{Entry, Outcome, Record, Start, SwapId};
use core::fmt;
use swap_keys::*;

/// An OMB payment is looked for from this many blocks before the talk. Ombre's chain can become shorter, but never
/// shorter than its last signed checkpoint. And no swap begins if that one has more than 30 blocks on top.
const BLOCKS_BEFORE: u64 = 100;

/// Why a swap does not come about. Nothing was paid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// This is not the message that the talk waits for.
    WrongMessage,
    /// The other side wants to swap something else.
    OtherTrade,
    /// The two programs come to different deals. They may have different versions.
    OtherDeal,
    /// The other side wants the escrow to open at an unusual time.
    UnusualTime,
    /// The deal is not possible.
    Deal(DealError),
    /// The other side's keys are not good.
    Keys(KeyError),
    /// The seller does not prove to have the OMB.
    NoReserve,
    /// This program or its user does not allow it.
    NotAllowed(&'static str),
    /// Something is missing on this side.
    NotPrepared(Waiting),
    /// A node or wallet of this side gave no answer.
    NoAnswer(NoAnswer),
    /// The engine does not work.
    Engine(EngineError),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongMessage => f.write_str("the other program sent an unexpected message"),
            Self::OtherTrade => f.write_str("the other side wants to swap something else"),
            Self::OtherDeal => f.write_str("the two programs come to different deals"),
            Self::UnusualTime => f.write_str("the escrow would have to open at an unusual time"),
            Self::Deal(error) => write!(f, "the deal is not possible: {error}"),
            Self::Keys(error) => write!(f, "the other side's keys are not good: {error}"),
            Self::NoReserve => f.write_str("the seller does not prove to have the OMB"),
            Self::NotAllowed(why) => f.write_str(why),
            Self::NotPrepared(what) => write!(f, "this side would have to wait {what}"),
            Self::NoAnswer(error) => error.fmt(f),
            Self::Engine(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<DealError> for Refusal {
    fn from(error: DealError) -> Self {
        Self::Deal(error)
    }
}

impl From<KeyError> for Refusal {
    fn from(error: KeyError) -> Self {
        Self::Keys(error)
    }
}

impl From<NoAnswer> for Refusal {
    fn from(error: NoAnswer) -> Self {
        Self::NoAnswer(error)
    }
}

impl<E: Into<EngineError>> From<E> for Refusal {
    fn from(error: E) -> Self {
        Self::Engine(error.into())
    }
}

/// One side of a talk.
pub struct Talk {
    role: Role,
    account: EvmAddress,
    trade: Trade,
    nonce: Word,
    /// The hash of the last message in either direction. The next one must name it.
    last: Word,
    stage: Stage,
}

/// Which message must come next.
enum Stage {
    Take,
    Accept,
    BuyerKeys(Box<Agreement>),
    SellerKeys(SwapId),
    Over,
}

struct Agreement {
    deal: Deal,
    open_by: u64,
}

/// What follows from a message.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    /// Send these to the other side, in this order.
    pub messages: Vec<Vec<u8>>,
    /// The swap, once both sides agree. The talk is over then, and [`Engine::step`] does the rest.
    pub swap: Option<SwapId>,
}

impl Talk {
    fn new(role: Role, account: EvmAddress, trade: Trade, stage: Stage) -> Result<Self, Refusal> {
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| KeyError::NoRandomness)?;
        Ok(Self {
            role,
            account,
            trade,
            nonce,
            last: [0; 32],
            stage,
        })
    }

    /// Writes this side's next message.
    fn say(&mut self, deal: Word, body: Body) -> Vec<u8> {
        let message = Message {
            deal,
            before: self.last,
            body,
        }
        .encode();
        self.last = message_hash(&message);
        message
    }
}

impl Engine {
    /// Offers a trade, as the side `role`, and waits for somebody who takes it.
    pub fn offer(
        &self,
        role: Role,
        account: EvmAddress,
        trade: Trade,
        chains: &mut Chains<'_>,
    ) -> Result<Talk, Refusal> {
        self.can_start(role, account, &trade, chains)?;
        Talk::new(role, account, trade, Stage::Take)
    }

    /// Takes the offer of somebody else, as the side `role`. The message is for the one who made the offer.
    pub fn take(
        &self,
        role: Role,
        account: EvmAddress,
        trade: Trade,
        chains: &mut Chains<'_>,
    ) -> Result<(Talk, Vec<u8>), Refusal> {
        self.can_start(role, account, &trade, chains)?;
        let mut talk = Talk::new(role, account, trade.clone(), Stage::Accept)?;
        let nonce = talk.nonce;
        let message = talk.say(
            [0; 32],
            Body::Take {
                trade,
                role,
                account,
                nonce,
            },
        );
        Ok((talk, message))
    }

    /// Handles a message of the other side. After any error the talk is over, and no message can bring it back.
    ///
    /// The caller must make sure that all messages of a talk come from the same other side.
    pub fn receive(
        &mut self,
        talk: &mut Talk,
        message: &[u8],
        chains: &mut Chains<'_>,
    ) -> Result<Reply, Refusal> {
        let stage = core::mem::replace(&mut talk.stage, Stage::Over);
        let begun = if let Stage::SellerKeys(id) = stage {
            Some(id)
        } else {
            None
        };
        let result = self.answer(talk, stage, message, chains);
        if let (Err(_), Some(id)) = (&result, begun) {
            self.save(id, chains.clock, Entry::Finished(Outcome::NothingPaid))?;
        }
        result
    }

    /// Ends a talk, for example because the other side does not answer any more.
    pub fn hang_up(&mut self, talk: Talk, clock: u64) -> Result<(), EngineError> {
        match talk.stage {
            Stage::SellerKeys(id) => self.cancel(id, clock),
            _ => Ok(()),
        }
    }

    fn answer(
        &mut self,
        talk: &mut Talk,
        stage: Stage,
        bytes: &[u8],
        chains: &mut Chains<'_>,
    ) -> Result<Reply, Refusal> {
        let message = Message::decode(bytes).ok_or(Refusal::WrongMessage)?;
        if message.before != talk.last {
            return Err(Refusal::WrongMessage);
        }
        talk.last = message_hash(bytes);
        match (stage, message.body) {
            (
                Stage::Take,
                Body::Take {
                    trade,
                    role,
                    account,
                    nonce,
                },
            ) => {
                if message.deal != [0; 32] {
                    return Err(Refusal::WrongMessage);
                }
                if trade != talk.trade || role == talk.role {
                    return Err(Refusal::OtherTrade);
                }
                let open_by = chains.clock.saturating_add(self.profile.open_within);
                let agreement = self.agreement(talk, account, nonce, open_by)?;
                let id = agreement.deal.id()?.to_word();
                let (account, nonce) = (talk.account, talk.nonce);
                let accept = talk.say(
                    id,
                    Body::Accept {
                        account,
                        nonce,
                        open_by,
                    },
                );
                self.exchange_keys(talk, agreement, vec![accept], chains)
            }
            (
                Stage::Accept,
                Body::Accept {
                    account,
                    nonce,
                    open_by,
                },
            ) => {
                // Both clocks may differ from the chain's.
                let earliest = chains.clock.saturating_add(self.profile.open_margin);
                let latest = chains
                    .clock
                    .saturating_add(self.profile.open_within)
                    .saturating_add(self.profile.clock_tolerance.saturating_mul(2));
                if !(earliest..=latest).contains(&open_by) {
                    return Err(Refusal::UnusualTime);
                }
                let agreement = self.agreement(talk, account, nonce, open_by)?;
                if message.deal != agreement.deal.id()?.to_word() {
                    return Err(Refusal::OtherDeal);
                }
                self.exchange_keys(talk, agreement, Vec::new(), chains)
            }
            (Stage::BuyerKeys(agreement), Body::BuyerKeys(keys)) => {
                if message.deal != agreement.deal.id()?.to_word() {
                    return Err(Refusal::OtherDeal);
                }
                self.answer_as_seller(talk, *agreement, &keys, chains)
            }
            (
                Stage::SellerKeys(id),
                Body::SellerKeys {
                    keys,
                    address,
                    reserve,
                },
            ) => {
                let record = self.swap(id).ok_or(EngineError::UnknownSwap)?;
                let deal = record.deal_id();
                if message.deal != deal.to_word() {
                    return Err(Refusal::OtherDeal);
                }
                let (public, view) = check_keys(&keys, Role::Seller, deal)?;
                // Both programs must have come to the same address before anything is paid.
                if record.agree(&public, &view)?.address != address {
                    return Err(Refusal::OtherDeal);
                }
                if chains.ombre.check_reserve(&reserve, &reserve_message(deal))? < record.deal().omb_amount {
                    return Err(Refusal::NoReserve);
                }
                self.save(id, chains.clock, Entry::Agreed { public, view })?;
                Ok(Reply {
                    messages: Vec::new(),
                    swap: Some(id),
                })
            }
            _ => Err(Refusal::WrongMessage),
        }
    }

    /// Puts together what both sides have said. The times and the factory come from this program alone.
    fn agreement(
        &self,
        talk: &Talk,
        other: EvmAddress,
        other_nonce: Word,
        open_by: u64,
    ) -> Result<Agreement, Refusal> {
        if other == talk.account {
            return Err(Refusal::NotAllowed("both sides have the same account"));
        }
        let (factory, times) = self.allowed(&talk.trade)?;
        let own = (talk.account, talk.nonce);
        let ((buyer, buyer_nonce), (seller, seller_nonce)) = match talk.role {
            Role::Buyer => (own, (other, other_nonce)),
            Role::Seller => ((other, other_nonce), own),
        };
        let deal = Deal {
            network: self.profile.network,
            omb_amount: talk.trade.omb_amount,
            omb_confirmations: talk.trade.confirmations,
            chain_id: self.profile.chain_id,
            factory,
            asset: talk.trade.asset,
            asset_amount: talk.trade.asset_amount,
            buyer,
            seller,
            t1_seconds: times.t1,
            t2_seconds: times.t2,
            buyer_nonce,
            seller_nonce,
        };
        Ok(Agreement { deal, open_by })
    }

    /// The buyer sends the keys first, because the seller's answer shows some of the coins in the seller's wallet.
    fn exchange_keys(
        &mut self,
        talk: &mut Talk,
        agreement: Agreement,
        mut messages: Vec<Vec<u8>>,
        chains: &mut Chains<'_>,
    ) -> Result<Reply, Refusal> {
        if talk.role == Role::Seller {
            talk.stage = Stage::BuyerKeys(Box::new(agreement));
            return Ok(Reply { messages, swap: None });
        }
        let start = self.make_secrets(talk, agreement, chains)?;
        let (deal, keys) = own_keys(&start)?;
        let id = self.begin(chains.clock, start, None)?;
        messages.push(talk.say(deal, Body::BuyerKeys(keys)));
        talk.stage = Stage::SellerKeys(id);
        Ok(Reply { messages, swap: None })
    }

    fn answer_as_seller(
        &mut self,
        talk: &mut Talk,
        agreement: Agreement,
        keys: &Keys,
        chains: &mut Chains<'_>,
    ) -> Result<Reply, Refusal> {
        let deal = agreement.deal.id()?;
        let (public, view) = check_keys(keys, Role::Buyer, deal)?;
        let start = self.make_secrets(talk, agreement, chains)?;
        let reserve = chains
            .ombre
            .prove_reserve(start.deal.omb_amount, &reserve_message(deal))?;
        let (word, keys) = own_keys(&start)?;
        let id = self.begin(chains.clock, start, Some(Entry::Agreed { public, view }))?;
        let address = self
            .swap(id)
            .and_then(Record::joint_address)
            .unwrap_or_default()
            .to_owned();
        let message = talk.say(
            word,
            Body::SellerKeys {
                keys,
                address,
                reserve,
            },
        );
        Ok(Reply {
            messages: vec![message],
            swap: Some(id),
        })
    }

    /// Checks once more whether a swap can start, and makes this side's secrets for it.
    fn make_secrets(
        &self,
        talk: &Talk,
        agreement: Agreement,
        chains: &mut Chains<'_>,
    ) -> Result<Start, Refusal> {
        let height = self.can_start(talk.role, talk.account, &talk.trade, chains)?;
        let (_, times) = self.allowed(&talk.trade)?;
        Ok(Start {
            role: talk.role,
            deal: agreement.deal,
            times,
            open_by: agreement.open_by,
            from_height: height.saturating_sub(BLOCKS_BEFORE),
            own_address: chains.ombre.new_address()?,
            spend: SpendShare::generate()?,
            view: ViewShare::generate()?,
        })
    }

    /// The factory and the times for a trade, if the chain's profile and the user allow it.
    fn allowed(&self, trade: &Trade) -> Result<(EvmAddress, crate::profile::Times), Refusal> {
        let profile = &self.profile;
        let factory = profile
            .factory
            .ok_or(Refusal::NotAllowed("swaps on this chain are not possible yet"))?;
        if profile.asset(&trade.asset).is_none() {
            return Err(Refusal::NotAllowed("this program does not know the asset"));
        }
        let times = profile.times(trade.confirmations);
        let times = times.ok_or(Refusal::NotAllowed(
            "this program does not know this number of confirmations",
        ))?;
        if trade.confirmations < self.limits.least_confirmations(trade.omb_amount) {
            return Err(Refusal::NotAllowed(
                "your settings want more confirmations for this amount",
            ));
        }
        if trade.omb_amount == 0 || trade.asset_amount == 0 {
            return Err(Refusal::Deal(DealError::Amount));
        }
        if trade.omb_amount < profile.least_omb {
            return Err(Refusal::NotAllowed("so little OMB is not worth the fees"));
        }
        if trade.omb_amount > self.limits.omb_per_swap {
            return Err(Refusal::NotAllowed(
                "your settings do not allow this much OMB in one swap",
            ));
        }
        Ok((factory, *times))
    }

    /// Checks everything that must be right on this side before a swap, and gives the height of the Ombre node.
    fn can_start(
        &self,
        role: Role,
        account: EvmAddress,
        trade: &Trade,
        chains: &mut Chains<'_>,
    ) -> Result<u64, Refusal> {
        let (factory, _) = self.allowed(trade)?;
        if self.records().count() >= self.limits.swaps {
            return Err(Refusal::NotAllowed(
                "your settings do not allow more swaps at the same time",
            ));
        }
        // Then nothing else can get in the way with a transaction from the same account.
        if self.uses(&account) || self.errand_on_ethereum() {
            return Err(Refusal::NotAllowed(
                "something that is not finished uses the account",
            ));
        }

        let place = Place {
            clock: chains.clock,
            account,
            asset: trade.asset,
            factory,
            escrow: None,
        };
        let evm = chains.evm.look(&place)?;
        if evm.chain_id != self.profile.chain_id {
            return Err(EngineError::Contradiction("the node belongs to another chain").into());
        }
        let difference = chains.clock.abs_diff(evm.latest.time);
        if evm.alive != Some(true) || difference > self.profile.clock_tolerance {
            return Err(Refusal::NotPrepared(Waiting::Clock));
        }
        if !evm.fixed.factory {
            return Err(Refusal::NotPrepared(Waiting::Factory));
        }
        let approvals = role == Role::Buyer && trade.asset != ETH;
        can_pay(
            role,
            &trade.asset,
            trade.asset_amount,
            approvals,
            &evm,
            &self.profile,
        )
        .map_err(Refusal::NotPrepared)?;

        let height = check_ombre(self.profile.network, chains);
        let height = height.ok_or(Refusal::NotPrepared(Waiting::OmbreNode))?;
        // Otherwise the buyer would have to take the payment back in the end.
        if !Fixed::ask(chains.ombre).keeps_up(height) {
            return Err(Refusal::NotPrepared(Waiting::Checkpoint));
        }
        if role == Role::Seller {
            // What is promised in other swaps must not be promised twice.
            let promised = self
                .records()
                .filter(|r| r.role() == Role::Seller && !r.payment_out);
            let needed = promised.fold(trade.omb_amount, |sum, r| sum.saturating_add(r.deal().omb_amount));
            if chains.ombre.balance()? < needed {
                return Err(Refusal::NotPrepared(Waiting::Funds));
            }
        }
        Ok(height)
    }
}

/// The deal ID, and what the other side gets to see of this side's keys.
fn own_keys(start: &Start) -> Result<(Word, Keys), Refusal> {
    let deal = start.deal.id()?;
    let keys = Keys {
        public: start.spend.public().to_bytes(),
        proof: KeyProof::new(&start.spend, start.role, deal)?.to_bytes(),
        view: *start.view.to_bytes(),
    };
    Ok((deal.to_word(), keys))
}

fn check_keys(keys: &Keys, role: Role, deal: DealId) -> Result<(PublicShare, ViewShare), KeyError> {
    let public = PublicShare::from_bytes(&keys.public)?;
    KeyProof::from_bytes(keys.proof).verify(&public, role, deal)?;
    Ok((public, ViewShare::from_bytes(&keys.view)?))
}

/// The message inside the proof that the seller has the OMB. So the proof is worth nothing in another deal.
fn reserve_message(deal: DealId) -> String {
    let mut text = String::from("Ombre Exchange v1 reserve:");
    for byte in deal.to_word() {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}
