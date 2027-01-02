// SPDX-License-Identifier: BSD-3-Clause
//! The swap engine of Ombre Exchange: it decides what one side of a swap does next, and makes sure that this side does
//! not lose its coins if the program stops at any moment. `docs/protocol.md` explains the rules.
//!
//! The engine has no connection of its own. Whoever uses it implements two traits: [`Evm`] for the chain with ETH and
//! the stablecoins, and [`Ombre`] for the user's own Ombre node and wallet. The crate `swap-nodes` does that.
//!
//! 1. [`Engine::offer`] or [`Engine::take`] begins a [`Talk`], and [`Engine::receive`] handles the messages of the
//!    other side. Four messages later, both sides have the same deal and the same joint address.
//! 2. [`Engine::step`] does the rest. It looks at both chains, does one thing, and says what it waits for.
//!
//! Every step follows the same order: look, decide, save, act. The decision is a plain function of what the [`Journal`]
//! holds and what the chains show. What must not be forgotten is on the disk before anybody else gets to see it. So a
//! program that was stopped just calls [`Engine::open`] and goes on.

mod chain;
mod codec;
mod decide;
mod engine;
mod errand;
mod journal;
pub mod message;
mod profile;
mod record;
mod talk;

pub use chain::{
    AccountView, Call, Chains, ErrandOrder, EscrowState, EthereumOrder, EthereumView, Evm, EvmView, InBlock,
    Incoming, NoAnswer, Ombre, OmbreNode, Order, Passage, Payment, Place, Reserve, Sending, Signed, Snapshot,
    Watch,
};
pub use decide::{Deadlines, Waiting, turn};
pub use engine::{Engine, EngineError, Step};
pub use errand::{Errand, ErrandRecord, Task};
pub use journal::{Journal, JournalError};
pub use message::Trade;
pub use profile::{Asset, ChainProfile, GasLimits, Inbox, Limits, Times};
pub use record::{Outcome, Record, SignedCall, SwapId};
pub use talk::{Refusal, Reply, Talk};
