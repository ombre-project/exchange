// SPDX-License-Identifier: BSD-3-Clause
//! What the engine needs to know from the two chains and what it asks them to do.
//!
//! The engine has no connection of its own. The crate `swap-nodes` implements these traits with real nodes, and the
//! tests of this crate do it with simulated chains.

use crate::decide::Fixed;
use crate::errand::Errand;
use core::fmt;
use swap_keys::{EscrowTerms, EvmAddress, JointAccount, JointSpendKey, Role, SpendShare, Word};

/// A node or wallet gave no usable answer. The program tries again later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoAnswer(pub String);

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no answer: {}", self.0)
    }
}

impl std::error::Error for NoAnswer {}

// ---------------------------------------------------------------------------------------------- The EVM chain

/// `state()` of an escrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscrowState {
    /// There is no escrow at this address.
    None,
    /// The buyer has paid.
    Open,
    /// The buyer has confirmed that the OMB arrived.
    Ready,
    /// The seller has taken the payment.
    Claimed,
    /// The buyer has taken the payment back.
    Refunded,
}

/// One escrow and the clock of its chain, as one block shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The time of the block.
    pub time: u64,
    /// `state()`
    pub state: EscrowState,
    /// `openedAt()`, or 0 if there is no escrow.
    pub opened_at: u64,
    /// `turn(terms)`: who can take the payment now, if anybody.
    pub turn: Option<Role>,
    /// How much of the agreed asset the escrow holds.
    pub balance: u128,
    /// The address and the terms in the factory's event `Opened` for this deal.
    pub opening: Option<(EvmAddress, EscrowTerms)>,
    /// The secret in the event `Claimed` or `Refunded`.
    pub secret: Option<Word>,
    /// Whether there was an event `PaidOut`.
    pub paid_out: bool,
    /// Whether the factory is there. ETH that somebody sends to an address without a contract is lost.
    pub factory: bool,
}

/// Everything about one swap on the EVM chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvmView {
    /// The chain that answered.
    pub chain_id: u64,
    /// The newest block.
    pub latest: Snapshot,
    /// The newest block that nobody can undo any more, by the rule of this chain. Two independent sources must agree
    /// on it.
    pub fixed: Snapshot,
    /// Whether this program has seen a new block in the last ten minutes, by its own clock. `None` if that is not
    /// clear, for example because the program has just started and the newest block is old.
    pub alive: Option<bool>,
    /// Ethereum, if transactions can be forced in through it.
    pub ethereum: Option<EthereumView>,
    /// What one unit of gas costs now.
    pub gas_price: u128,
    /// How much gas the chain adds to each transaction for publishing it on Ethereum. 0 on Ethereum itself.
    pub data_gas: u64,
    /// This side's account: how many transactions it has made.
    pub nonce: u64,
    /// This side's account: its ETH.
    pub eth: u128,
    /// This side's account: how much it has of the agreed asset.
    pub asset: u128,
    /// How much of the agreed token the factory may take from this side's account.
    pub allowance: u128,
    /// False if the token does not let the escrow pay anybody now, because its issuer has frozen it. This matters only
    /// to the seller of an open escrow. For everybody else it is always true.
    pub payable: bool,
}

impl EvmView {
    /// The time in the real world: by the clock of this computer, unless Ethereum shows that it is slow.
    pub(crate) fn real_time(&self, clock: u64) -> u64 {
        clock.max(self.ethereum.as_ref().map_or(0, |ethereum| ethereum.time))
    }
}

/// Ethereum, as far as it is a way into the chain of a swap. One account there pays for all swaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EthereumView {
    /// The time of the newest block that Ethereum has finalized.
    pub time: u64,
    /// What one unit of gas costs there now.
    pub gas_price: u128,
    /// The account that pays there: how many transactions it has made.
    pub nonce: u64,
    /// The account that pays there: its ETH.
    pub eth: u128,
}

/// One account of the user, for an errand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountView {
    /// How many transactions it has made.
    pub nonce: u64,
    /// The same in the newest block that nobody can undo any more.
    pub final_nonce: u64,
    /// Its ETH.
    pub eth: u128,
    /// What one unit of gas costs now.
    pub gas_price: u128,
}

/// A transaction that this program can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// Allows the factory to take this much of the token.
    Approve(u128),
    /// Opens the escrow and pays into it.
    Open,
    /// Confirms that the OMB have arrived.
    Ready,
    /// Takes the payment as the seller, and publishes `b`.
    Claim,
    /// Takes the payment back as the buyer, and publishes `a`.
    Refund,
    /// Repeats a payment that failed.
    Payout,
    /// Sends a payment that failed to another address.
    PayoutTo(EvmAddress),
    /// On Ethereum: puts the signed transaction with this hash into the chain's inbox there.
    Deposit(Word),
    /// On Ethereum: forces the chain to take it out of the inbox.
    Force(Word),
    /// What the user wants to do apart from the swaps.
    Errand,
}

impl Call {
    /// Whether this transaction is one on Ethereum, and not on the chain of the swap.
    pub(crate) fn is_on_ethereum(&self) -> bool {
        matches!(self, Self::Deposit(_) | Self::Force(_))
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Approve(_) => "approve",
            Self::Open => "open",
            Self::Ready => "ready",
            Self::Claim => "claim",
            Self::Refund => "refund",
            Self::Payout => "payout",
            Self::PayoutTo(_) => "payoutTo",
            Self::Deposit(_) => "sendL2Message",
            Self::Force(_) => "forceInclusion",
            Self::Errand => "errand",
        })
    }
}

/// A transaction to sign.
#[derive(Debug)]
pub struct Order<'a> {
    /// What it does.
    pub call: Call,
    /// The chain that it is for.
    pub chain_id: u64,
    /// The account that sends it.
    pub account: EvmAddress,
    /// Its number among the transactions of that account.
    pub nonce: u64,
    /// The contract that opens escrows.
    pub factory: EvmAddress,
    /// The escrow of this swap.
    pub escrow: EvmAddress,
    /// The terms that go into every call of the factory and of the escrow.
    pub terms: &'a EscrowTerms,
    /// The earliest and the latest time at which `open` may run.
    pub open_between: (u64, u64),
    /// The secret that a claim or refund publishes.
    pub secret: Option<&'a SpendShare>,
    /// All the gas that it may use.
    pub gas_limit: u64,
    /// The highest price for one unit of gas.
    pub max_fee: u128,
}

/// What a transaction needs on Ethereum now, so that it gets into a block of the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    /// False: put it into the inbox. True: it has been there for long enough, so force it in.
    pub force: bool,
    /// The contract to call.
    pub to: EvmAddress,
    /// The bytes of the call.
    pub data: Vec<u8>,
}

/// A transaction on Ethereum to sign, for the account that pays there.
#[derive(Clone, Copy, Debug)]
pub struct EthereumOrder<'a> {
    /// What it does.
    pub passage: &'a Passage,
    /// Its number among the transactions of the account.
    pub nonce: u64,
    /// All the gas that it may use.
    pub gas_limit: u64,
    /// The highest price for one unit of gas.
    pub max_fee: u128,
}

/// The transaction of an errand to sign.
#[derive(Clone, Copy, Debug)]
pub struct ErrandOrder<'a> {
    /// What it does.
    pub errand: &'a Errand,
    /// The ETH that goes with it.
    pub eth: u128,
    /// Its number among the transactions of the account.
    pub nonce: u64,
    /// All the gas that it may use.
    pub gas_limit: u64,
    /// The highest price for one unit of gas.
    pub max_fee: u128,
}

/// A signed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    /// Its hash, under which everybody can find it.
    pub hash: Word,
    /// Its bytes, ready to send.
    pub raw: Vec<u8>,
}

/// Both chains, and the time.
pub struct Chains<'a> {
    /// The EVM chain.
    pub evm: &'a mut dyn Evm,
    /// The user's own Ombre node and wallet.
    pub ombre: &'a mut dyn Ombre,
    /// The time by the clock of this computer, in seconds since 1970.
    pub clock: u64,
}

/// Where to look on the EVM chain, and when.
#[derive(Clone, Copy, Debug)]
pub struct Place<'a> {
    /// The time by the clock of this computer. Only by looking again and again can anybody tell whether there are new
    /// blocks.
    pub clock: u64,
    /// This side's account.
    pub account: EvmAddress,
    /// The agreed asset.
    pub asset: EvmAddress,
    /// The contract that opens escrows.
    pub factory: EvmAddress,
    /// The escrow, once its terms are known.
    pub escrow: Option<(EvmAddress, &'a EscrowTerms)>,
}

/// The EVM chain of a swap, and the keys of this side's accounts there.
pub trait Evm {
    /// Reads everything that the engine needs to decide.
    fn look(&mut self, place: &Place<'_>) -> Result<EvmView, NoAnswer>;

    /// Signs a transaction and does not send it.
    fn sign(&mut self, order: &Order<'_>) -> Result<Signed, NoAnswer>;

    /// Sends a signed transaction. The engine repeats this until the transaction is in a block, so a transaction that
    /// the node already knows is no error.
    fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer>;

    /// What this signed transaction needs on Ethereum now. `deposits` are the hashes of all transactions that this side
    /// has signed to put it into the inbox. `None`: it is there, and nothing can be done for now.
    fn passage(&mut self, raw: &[u8], deposits: &[Word]) -> Result<Option<Passage>, NoAnswer>;

    /// Signs a transaction on Ethereum and does not send it.
    fn sign_on_ethereum(&mut self, order: &EthereumOrder<'_>) -> Result<Signed, NoAnswer>;

    /// Sends a signed transaction to Ethereum, like [`Evm::send`].
    fn send_to_ethereum(&mut self, raw: &[u8]) -> Result<(), NoAnswer>;

    /// Reads an account of the user.
    fn account(&mut self, account: &EvmAddress, on_ethereum: bool) -> Result<AccountView, NoAnswer>;

    /// All the gas that an errand may use, a good deal more than it needs now. The error says why it would not work.
    fn errand_gas(&mut self, errand: &Errand) -> Result<u64, NoAnswer>;

    /// Signs the transaction of an errand and does not send it.
    fn sign_errand(&mut self, order: &ErrandOrder<'_>) -> Result<Signed, NoAnswer>;

    /// Whether an errand has worked. One of these transactions is in a final block, unless another program has used the
    /// same account.
    fn errand_worked(&mut self, errand: &Errand, transactions: &[Word]) -> Result<bool, NoAnswer>;
}

// ---------------------------------------------------------------------------------------------- Ombre

/// What an Ombre node says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmbreNode {
    /// `nettype` in `get_info`.
    pub nettype: String,
    /// The hash of block 0.
    pub genesis: Word,
    /// How many blocks it has.
    pub height: u64,
    /// Whether it has all blocks of the network.
    pub synchronized: bool,
}

impl OmbreNode {
    /// Whether a payment that is sent now will be final in time: the checkpoint signers are at work, if this is the last
    /// block that they have made final, or there are none.
    pub fn is_settled(&self, fixed: Option<u64>) -> bool {
        fixed.map_or(Fixed::NoSigners, Fixed::UpTo).keeps_up(self.height)
    }
}

/// The joint address of a swap, and what is needed to watch it.
#[derive(Clone, Copy, Debug)]
pub struct Watch<'a> {
    /// The joint keys. They hold the view key.
    pub joint: &'a JointAccount,
    /// The address, computed by this program from the keys.
    pub address: &'a str,
    /// No payment can be in an earlier block.
    pub from_height: u64,
}

/// Something that arrived at the joint address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Incoming {
    /// The amount of this one output.
    pub amount: u64,
    /// `unlock_time` of its transaction.
    pub unlock_time: u64,
    /// Whether it was newly mined.
    pub coinbase: bool,
    /// The block that contains it, or `None` while it is in no block.
    pub block: Option<InBlock>,
}

/// The place of something in Ombre's chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InBlock {
    /// The height of its block.
    pub height: u64,
    /// How many blocks follow that one.
    pub blocks_after: u32,
}

/// An OMB payment that the wallet has made. It is sent separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payment {
    /// Its transaction ID.
    pub txid: Word,
    /// What the wallet needs to send it.
    pub data: Vec<u8>,
}

/// Whether an OMB payment can still arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending {
    /// The network has it.
    Sent,
    /// It can never get into a block, because its coins were spent in another transaction, and that one has the usual
    /// number of confirmations.
    Impossible,
}

/// The proof that somebody has OMB, from `get_reserve_proof` of Ombre's wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reserve {
    /// The main address of the wallet.
    pub address: String,
    /// The proof.
    pub proof: String,
}

/// The user's own Ombre node and wallet.
pub trait Ombre {
    /// Asks the node which chain it has.
    fn node(&mut self) -> Result<OmbreNode, NoAnswer>;

    /// The height of the newest block that Ombre's checkpoint signers have made final. Nobody can undo that block or one
    /// before it any more. `None`: this network has no such signers.
    fn fixed(&mut self) -> Result<Option<u64>, NoAnswer>;

    /// A new address of the user's wallet, for the OMB that come out of a swap.
    fn new_address(&mut self) -> Result<String, NoAnswer>;

    /// How much OMB the user's wallet can spend now.
    fn balance(&mut self) -> Result<u64, NoAnswer>;

    /// Proves that the user's wallet has at least this much. The proof is worth nothing with another message.
    fn prove_reserve(&mut self, amount: u64, message: &str) -> Result<Reserve, NoAnswer>;

    /// How much OMB a proof shows that is not spent, or 0 if the proof is not good.
    fn check_reserve(&mut self, reserve: &Reserve, message: &str) -> Result<u64, NoAnswer>;

    /// Lists everything that arrived at the joint address, in blocks or not, spent or not.
    fn incoming(&mut self, watch: &Watch<'_>) -> Result<Vec<Incoming>, NoAnswer>;

    /// Makes a payment of exactly this amount in one output, and does not send it.
    fn make_payment(&mut self, address: &str, amount: u64) -> Result<Payment, NoAnswer>;

    /// Sends a payment. The engine repeats this until the payment shows up at the joint address.
    fn send_payment(&mut self, payment: &Payment) -> Result<Sending, NoAnswer>;

    /// Sends everything on to `to` that can be spent at the joint address, unless that is on its way already. Gives the
    /// transaction ID once the OMB have the usual number of confirmations there, and Ombre does not undo that any more.
    fn collect(&mut self, watch: &Watch<'_>, key: &JointSpendKey, to: &str)
    -> Result<Option<Word>, NoAnswer>;
}
