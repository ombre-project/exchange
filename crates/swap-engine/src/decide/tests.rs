// SPDX-License-Identifier: BSD-3-Clause
//! Compares the decisions with the rules of docs/protocol.md in every situation: each state of the escrow, each moment
//! around a deadline, each way in which the OMB can look, and everything that this side can have done before.
//!
//! The rules are written here in another way than in decide.rs: as what must never happen, and what must.

use super::*;
use crate::chain::{InBlock, OmbreNode, Payment};
use crate::record::Start;
use swap_keys::*;

const OPENED: u64 = 1_800_000_000;
const OPEN_BY: u64 = OPENED + 60;
const HOUR: u64 = 3600;
const T1: u64 = 30 * HOUR;
const T2: u64 = 56 * HOUR;
/// Arbitrum One's longest way through Ethereum, with the hour that its clock may run ahead.
const FORCED: u64 = 25 * HOUR + 1800;
const OUTAGE: u64 = 8 * HOUR;

/// Seconds after the opening: every deadline, and the seconds next to it.
fn ages() -> Vec<u64> {
    let deadlines = [
        5400,
        6000,
        4 * HOUR,
        T1 - FORCED,
        T1 - OUTAGE,
        T1,
        T2 - FORCED,
        T2 - OUTAGE,
        T2,
        T2 + 24 * HOUR,
    ];
    let mut ages: Vec<u64> = deadlines.iter().flat_map(|at| [at - 1, *at, at + 1]).collect();
    ages.extend([600, 2 * HOUR, 12 * HOUR, 40 * HOUR, 200 * HOUR]);
    ages
}

const OMB: [Option<OmbView>; 9] = {
    const fn view(arrival: Arrival, empty: bool, in_a_block: bool, in_time: bool) -> Option<OmbView> {
        Some(OmbView {
            arrival,
            empty,
            in_a_block,
            in_time,
        })
    }
    [
        None,
        view(Arrival::Missing, true, false, true),
        view(Arrival::Missing, true, false, false),
        view(Arrival::Missing, false, false, true),
        view(Arrival::Missing, false, true, true),
        view(Arrival::Pool, false, false, true),
        view(Arrival::Block, false, true, true),
        view(Arrival::Confirmed, false, true, true),
        view(Arrival::Final, false, true, true),
    ]
};

const PROFILE: ChainProfile = ChainProfile {
    network: Network::Regtest,
    factory: Some([0xfa; 20]),
    ..ChainProfile::ARBITRUM_ONE
};

fn spend_share(n: u8) -> SpendShare {
    SpendShare::from_bytes(&core::array::from_fn(|i| if i == 0 { n } else { 0 })).unwrap()
}

fn view_share(n: u8) -> ViewShare {
    ViewShare::from_bytes(&core::array::from_fn(|i| if i == 0 { n } else { 0 })).unwrap()
}

/// A swap for 1000 units of ETH whose escrow is open, after these entries.
fn record(role: Role, entries: Vec<Entry>) -> Record {
    let opened = Entry::Opened { at: OPENED };
    agreed(role, ETH, [opened].into_iter().chain(entries))
}

/// A swap for 1000 units of this asset. The keys are agreed, and these entries follow.
fn agreed(role: Role, asset: EvmAddress, entries: impl IntoIterator<Item = Entry>) -> Record {
    let deal = Deal {
        network: Network::Regtest,
        omb_amount: 5000,
        omb_confirmations: 20,
        chain_id: ARBITRUM_ONE,
        factory: [0xfa; 20],
        asset,
        asset_amount: 1000,
        buyer: [1; 20],
        seller: [2; 20],
        t1_seconds: T1 as u32,
        t2_seconds: T2 as u32,
        buyer_nonce: [3; 32],
        seller_nonce: [4; 32],
    };
    let (own, other) = if role == Role::Buyer { (5, 6) } else { (6, 5) };
    let mut record = Record::new(Start {
        role,
        deal,
        times: *PROFILE.times(20).unwrap(),
        open_by: OPEN_BY,
        from_height: 0,
        own_address: "own".into(),
        spend: spend_share(own),
        view: view_share(own + 10),
    })
    .unwrap();
    let keys = Entry::Agreed {
        public: spend_share(other).public(),
        view: view_share(other + 10),
    };
    for entry in [keys].into_iter().chain(entries) {
        record.apply(OPENED, entry).unwrap();
    }
    record
}

fn signed(call: Call) -> Entry {
    Entry::Signed {
        call,
        nonce: 0,
        max_fee: 1,
        hash: [0; 32],
        raw: Vec::new(),
    }
}

fn payment() -> Entry {
    Entry::Payment(Payment {
        txid: [0; 32],
        data: Vec::new(),
    })
}

/// One block. After a claim or refund, the secret of the winner is there.
fn snapshot(record: &Record, state: EscrowState, age: u64, paid_out: bool) -> Snapshot {
    let agreed = record.agreed.as_ref().unwrap();
    let open = state != EscrowState::None;
    let over = matches!(state, EscrowState::Claimed | EscrowState::Refunded);
    let winner = if state == EscrowState::Claimed { 6 } else { 5 };
    Snapshot {
        time: OPENED + age,
        state,
        opened_at: if open { OPENED } else { 0 },
        turn: if open {
            turn(state, age, T1 as u32, T2 as u32)
        } else {
            None
        },
        balance: if open && !paid_out { 1000 } else { 0 },
        opening: open.then(|| (agreed.escrow, agreed.terms.clone())),
        secret: over.then(|| *spend_share(winner).to_evm_word()),
        paid_out,
        factory: true,
    }
}

/// What the escrow holds as long as it has not paid, and whether the token lets it pay: everything is as agreed, the
/// issuer has frozen it, or the issuer has taken a part or all of it away.
const MONEY: [(u128, bool); 4] = [(1000, true), (1000, false), (999, true), (0, false)];

/// One situation, with what the rules talk about.
struct Case<'a> {
    record: &'a Record,
    view: View,
    omb: Option<OmbView>,
    latest: EscrowState,
    fixed: EscrowState,
    /// Whether the payment has left the escrow, by the newest block and by the newest final one.
    paid_out: [bool; 2],
    /// One of MONEY.
    money: (u128, bool),
    /// Seconds after the opening, by the clock of the newest block, of the newest final block, and of Ethereum.
    chain: u64,
    fixed_age: u64,
    ethereum: Option<u64>,
    /// Whether the account on Ethereum has enough ETH for the whole way through it.
    rich: bool,
    alive: Option<bool>,
    /// The later one of the chain's clock and the computer's, and the time in the real world.
    now: u64,
    real: u64,
}

impl Case<'_> {
    /// Whether the chain can never again have a block before this moment.
    fn passed(&self, age: u64) -> bool {
        self.fixed_age >= age
            || (self.alive == Some(false) && self.ethereum.is_some_and(|ethereum| ethereum >= age))
    }

    fn arrived(&self, arrival: Arrival) -> bool {
        self.omb.is_some_and(|omb| omb.arrival == arrival)
    }
}

/// Calls `check` with the decision in every situation. Gives the number of situations.
fn in_every_situation(records: &[Record], mut check: impl FnMut(&Case<'_>, Next, &str)) -> u32 {
    use EscrowState::{Claimed, None as NoEscrow, Open, Ready, Refunded};
    // What the newest block can show after the newest final one, and whether the payment has left the escrow.
    let states = [
        (Open, Open, [false, false]),
        (Open, NoEscrow, [false, false]),
        (Ready, NoEscrow, [false, false]),
        (Ready, Open, [false, false]),
        (Ready, Ready, [false, false]),
        (Claimed, Open, [true, false]),
        (Claimed, Ready, [false, false]),
        (Claimed, Ready, [true, false]),
        (Claimed, Claimed, [false, false]),
        (Claimed, Claimed, [true, false]),
        (Claimed, Claimed, [true, true]),
        (Refunded, Open, [false, false]),
        (Refunded, Open, [true, false]),
        (Refunded, Refunded, [false, false]),
        (Refunded, Refunded, [true, false]),
        (Refunded, Refunded, [true, true]),
    ];
    let mut count = 0;
    for (number, record) in records.iter().enumerate() {
        for (latest, fixed, paid_out) in states {
            for (chain, money) in ages().into_iter().flat_map(|age| MONEY.map(|money| (age, money))) {
                for (lag, alive, eth, clock_error) in situations() {
                    let fixed_age = chain.saturating_sub(lag);
                    let clock = (OPENED + chain).checked_add_signed(clock_error).unwrap();
                    let ethereum = eth
                        .map(|_| clock - OPENED.min(clock))
                        .map(|age| age.saturating_sub(780));
                    let evm = EvmView {
                        chain_id: ARBITRUM_ONE,
                        latest: Snapshot {
                            balance: if paid_out[0] { 0 } else { money.0 },
                            ..snapshot(record, latest, chain, paid_out[0])
                        },
                        fixed: snapshot(record, fixed, fixed_age, paid_out[1]),
                        alive,
                        ethereum: ethereum.map(|age| EthereumView {
                            time: OPENED + age,
                            gas_price: ETHEREUM_PRICE,
                            nonce: 0,
                            eth: eth.unwrap_or(0),
                        }),
                        gas_price: 1,
                        data_gas: 0,
                        nonce: 0,
                        eth: u128::MAX,
                        asset: u128::MAX,
                        allowance: 0,
                        payable: money.1,
                    };
                    for omb in OMB {
                        let view = View {
                            clock,
                            evm: Some(evm.clone()),
                            omb,
                        };
                        let decision = next(record, &view, &PROFILE);
                        let what = format!(
                            "record {number}, {latest:?} after {chain} s, final {fixed:?} after {fixed_age} s, \
                             paid out {paid_out:?}, holds {money:?}, alive {alive:?}, Ethereum {ethereum:?} with \
                             {eth:?}, clock error {clock_error}, {omb:?}: {decision:?}"
                        );
                        let now = chain.max(clock.saturating_sub(OPENED));
                        let real = clock.saturating_sub(OPENED).max(ethereum.unwrap_or(0));
                        let case = Case {
                            record,
                            view,
                            omb,
                            latest,
                            fixed,
                            paid_out,
                            money,
                            chain,
                            fixed_age,
                            ethereum,
                            rich: eth == Some(PASSAGE),
                            alive,
                            now,
                            real,
                        };
                        check(&case, decision, &what);
                        count += 1;
                    }
                }
            }
        }
    }
    count
}

/// What one unit of gas costs on Ethereum, and the least ETH for the way through it: 1.6 million gas at twice the
/// price.
const ETHEREUM_PRICE: u128 = 3;
const PASSAGE: u128 = 1_600_000 * 2 * ETHEREUM_PRICE;

/// How far the final block is behind, whether there are new blocks, how much ETH the account on Ethereum has if there
/// is a way through it, and how far the computer's clock is ahead of the chain's.
fn situations() -> Vec<(u64, Option<bool>, Option<u128>, i64)> {
    let mut all = Vec::new();
    for lag in [0, 900, 3 * HOUR] {
        for alive in [Some(true), Some(false), None] {
            for eth in [Some(PASSAGE), Some(PASSAGE - 1), None] {
                for clock_error in [0, -(HOUR as i64), 24 * HOUR as i64] {
                    all.push((lag, alive, eth, clock_error));
                }
            }
        }
    }
    all
}

impl core::fmt::Debug for Next {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Wait(what) => write!(f, "wait {what}"),
            Self::Save(entry) => write!(f, "save {:?}", entry.encode().0),
            Self::Send {
                call,
                directly,
                through_ethereum,
            } => {
                write!(
                    f,
                    "send {call}, directly {directly}, through Ethereum {through_ethereum:?}"
                )
            }
            Self::MakePayment => f.write_str("make the payment"),
            Self::Collect => f.write_str("collect"),
        }
    }
}

#[test]
fn the_buyer_follows_the_rules_in_every_situation() {
    let revealed = || Entry::Revealed(spend_share(6));
    let records = [
        record(Role::Buyer, vec![signed(Call::Open)]),
        record(Role::Buyer, vec![signed(Call::Open), signed(Call::Ready)]),
        record(Role::Buyer, vec![signed(Call::Open), signed(Call::Refund)]),
        record(Role::Buyer, vec![signed(Call::Open), revealed()]),
        record(
            Role::Buyer,
            vec![signed(Call::Open), signed(Call::Ready), revealed()],
        ),
        record(
            Role::Buyer,
            vec![signed(Call::Open), signed(Call::Refund), revealed()],
        ),
    ];
    let mut sent = [0; 2];
    let count = in_every_situation(&records, |case, decision, what| {
        let confirming = case.record.has_signed(Call::Ready);
        let refunding = case.record.has_signed(Call::Refund);
        let open = case.latest == EscrowState::Open;
        let undecided = open || case.latest == EscrowState::Ready;
        let before_t1 = open && case.chain < T1;
        let known = case.record.revealed.is_some();
        let in_a_block = [Arrival::Block, Arrival::Confirmed, Arrival::Final];
        if known && in_a_block.iter().any(|arrival| case.arrived(*arrival)) {
            assert!(matches!(decision, Next::Collect), "{what}");
            return;
        }

        // When the time for a refund has come, by the payment that is there.
        let time_for_refund = match case.omb.map(|omb| omb.arrival) {
            Some(Arrival::Missing) => case.now >= 6000,
            None | Some(Arrival::Pool) => case.now >= 4 * HOUR,
            // Without a checkpoint, no number of confirmations is enough.
            Some(Arrival::Block | Arrival::Confirmed) => case.now >= 4 * HOUR && case.now < T1 - OUTAGE,
            Some(Arrival::Final) => false,
        };
        let worthless = case.omb.is_some_and(|omb| omb.empty);
        // Without enough ETH there, only a transaction that is signed already goes through Ethereum.
        let way = |call| case.ethereum.is_some() && (case.rich || case.record.has_signed(call));
        // The payment has come back, but it is still in the escrow.
        let stuck = case.latest == EscrowState::Refunded && !case.paid_out[0];
        let gone = stuck && case.money.0 == 0;
        match decision {
            Next::Send {
                call: Call::Refund,
                directly,
                through_ethereum,
            } => {
                sent[0] += 1;
                assert!(undecided, "{what}");
                if !case.passed(T2) {
                    assert!(before_t1 && !confirming, "{what}");
                    assert!(refunding || time_for_refund, "{what}");
                    assert!(!directly || case.alive == Some(true) || worthless, "{what}");
                    let last = if worthless || refunding { T1 } else { T1 - FORCED };
                    assert_eq!(
                        through_ethereum.is_some(),
                        way(Call::Refund) && case.real <= last,
                        "{what}"
                    );
                }
                assert!(through_ethereum.is_none() || way(Call::Refund), "{what}");
                assert!(directly || through_ethereum.is_some(), "{what}");
            }
            Next::Send {
                call: Call::Ready,
                directly,
                through_ethereum,
            } => {
                sent[1] += 1;
                assert!(directly && before_t1 && !refunding && !case.passed(T2), "{what}");
                assert!(confirming || case.arrived(Arrival::Final), "{what}");
                // It contains no secret, so it is never too late to try.
                let possible = case.real <= T1 && way(Call::Ready);
                assert_eq!(
                    through_ethereum,
                    possible.then_some(OPENED + T1 - FORCED),
                    "{what}"
                );
            }
            Next::Send {
                call: Call::Payout,
                directly,
                through_ethereum,
            } => {
                assert!(stuck && !gone && directly, "{what}");
                assert_eq!(
                    through_ethereum.is_some(),
                    case.ethereum.is_some() && case.rich,
                    "{what}"
                );
            }
            Next::Send { call, .. } => panic!("the buyer sends {call} in {what}"),
            Next::MakePayment => panic!("{what}"),
            // Something else than the agreed payment is better than nothing.
            Next::Collect => {
                assert!(known && case.latest == EscrowState::Claimed, "{what}");
                assert!(case.omb.is_some_and(|omb| omb.in_a_block), "{what}");
            }
            Next::Save(Entry::Revealed(_)) => {
                assert!(case.latest == EscrowState::Claimed && !known, "{what}")
            }
            Next::Save(Entry::Finished(Outcome::Returned)) => {
                assert!(case.fixed == EscrowState::Refunded && case.paid_out[1], "{what}");
            }
            Next::Save(Entry::Finished(Outcome::Lost)) => {
                assert!(
                    case.fixed == EscrowState::Claimed && case.fixed_age >= T2 + 24 * HOUR,
                    "{what}"
                );
                assert!(case.omb.is_some(), "{what}");
            }
            Next::Save(entry) => panic!("saves {:?} in {what}", entry.encode().0),
            Next::Wait(reason) => {
                // Nothing that must be done may be forgotten.
                assert!(!(undecided && case.passed(T2)), "{what}");
                assert!(
                    !(before_t1 && !refunding && case.arrived(Arrival::Final)),
                    "{what}"
                );
                let last = if refunding { T1 } else { T1 - FORCED };
                let possible =
                    case.alive == Some(true) || worthless || (case.real <= last && way(Call::Refund));
                assert!(
                    !(before_t1 && (time_for_refund || refunding) && possible),
                    "{what}"
                );
                assert!(case.latest != EscrowState::Claimed || known, "{what}");
                assert!(!stuck || gone, "{what}");
                assert_eq!(reason == Waiting::Frozen, gone, "{what}");
            }
        }
    });
    assert!(
        count > 500_000 && sent.iter().all(|n| *n > 1000),
        "{count} situations, {sent:?}"
    );
}

#[test]
fn the_seller_follows_the_rules_in_every_situation() {
    let paid = || vec![payment(), Entry::PaymentOut];
    let delivered = || vec![payment(), Entry::PaymentOut, Entry::Delivered];
    let with = |mut entries: Vec<Entry>, entry| {
        entries.push(entry);
        entries
    };
    let revealed = || Entry::Revealed(spend_share(5));
    let records = [
        record(Role::Seller, vec![]),
        record(Role::Seller, vec![payment()]),
        record(Role::Seller, paid()),
        record(Role::Seller, delivered()),
        record(Role::Seller, with(delivered(), signed(Call::Claim))),
        record(Role::Seller, with(paid(), revealed())),
        record(
            Role::Seller,
            with(with(delivered(), signed(Call::Claim)), revealed()),
        ),
    ];
    let mut done = [0; 2];
    let count = in_every_situation(&records, |case, decision, what| {
        let r = case.record;
        let known = r.revealed.is_some();
        let in_a_block = [Arrival::Block, Arrival::Confirmed, Arrival::Final];
        if known && in_a_block.iter().any(|arrival| case.arrived(*arrival)) {
            assert!(matches!(decision, Next::Collect), "{what}");
            return;
        }
        let undecided = matches!(case.latest, EscrowState::Open | EscrowState::Ready);
        // The buyer cannot take the payment back any more, whatever happens to blocks that are not final. Or `b` is
        // out.
        let claiming = r.has_signed(Call::Claim);
        let certain = claiming || case.fixed == EscrowState::Ready || case.passed(T1);
        let direct = case.alive == Some(true) && (claiming || case.now <= T2 - OUTAGE);
        let way = case.ethereum.is_some() && (case.rich || claiming);
        let forced = way && case.real <= if claiming { T2 } else { T2 - FORCED };
        // Nobody gives `b` away for less than the agreed payment. What is out already is another matter.
        let whole = case.money == (1000, true);
        let pays = whole || claiming;
        let can_claim =
            undecided && r.delivered && !known && certain && pays && case.chain < T2 && (direct || forced);
        let can_pay = case.latest == EscrowState::Open
            && case.fixed == EscrowState::Open
            && case.now <= 5400
            && case.alive == Some(true)
            && case.omb.is_some_and(|omb| omb.in_time)
            && whole
            && !r.payment_out;
        let stuck = case.latest == EscrowState::Claimed && !known && !case.paid_out[0];
        let gone = stuck && case.money.0 == 0;
        match decision {
            Next::Send {
                call: Call::Claim,
                directly,
                through_ethereum,
            } => {
                done[0] += 1;
                assert!(can_claim, "{what}");
                assert_eq!((directly, through_ethereum.is_some()), (direct, forced), "{what}");
            }
            Next::Send {
                call: Call::Payout,
                directly,
                through_ethereum,
            } => {
                assert!(stuck && !gone && directly, "{what}");
                assert_eq!(
                    through_ethereum.is_some(),
                    case.ethereum.is_some() && case.rich,
                    "{what}"
                );
            }
            Next::Send { call, .. } => panic!("the seller sends {call} in {what}"),
            Next::MakePayment => assert!(can_pay && r.payment.is_none(), "{what}"),
            Next::Save(Entry::PaymentOut) => {
                done[1] += 1;
                assert!(can_pay && r.payment.is_some(), "{what}");
            }
            Next::Save(Entry::Delivered) => {
                let confirmed = case.arrived(Arrival::Confirmed) || case.arrived(Arrival::Final);
                assert!(r.payment_out && !r.delivered && confirmed, "{what}");
            }
            Next::Save(Entry::Revealed(_)) => {
                assert!(
                    case.latest == EscrowState::Refunded && r.payment_out && !known,
                    "{what}"
                );
            }
            Next::Save(Entry::Finished(Outcome::Swapped)) => {
                assert!(case.fixed == EscrowState::Claimed && case.paid_out[1], "{what}");
            }
            Next::Save(Entry::Finished(Outcome::NothingPaid)) => {
                assert!(!r.payment_out && !can_pay, "{what}")
            }
            Next::Save(entry) => panic!("saves {:?} in {what}", entry.encode().0),
            Next::Collect => panic!("{what}"),
            Next::Wait(reason) => {
                assert!(!can_claim && !can_pay && (!stuck || gone), "{what}");
                assert!(!gone || reason == Waiting::Frozen, "{what}");
                if undecided && r.delivered && !known && case.chain < T2 {
                    // What the user gets to read while the claim has to wait
                    let expected = if !claiming && case.now > T2 - OUTAGE {
                        Waiting::Refund
                    } else if !pays {
                        Waiting::Frozen
                    } else if case.alive != Some(true) {
                        Waiting::Chain
                    } else if case.latest == EscrowState::Ready || case.chain >= T1 {
                        Waiting::Final
                    } else {
                        Waiting::Ready
                    };
                    assert_eq!(reason, expected, "{what}");
                }
            }
        }
        let _ = &case.view;
    });
    assert!(
        count > 500_000 && done.iter().all(|n| *n > 100),
        "{count} situations, {done:?}"
    );
}

/// A token whose allowance can only change from or to 0.
const TOKEN: EvmAddress = [7; 20];
const USUAL_TOKEN: EvmAddress = [8; 20];

/// The same profile with these tokens.
const WITH_TOKENS: ChainProfile = {
    const fn asset(address: EvmAddress, approve_from_zero: bool) -> crate::profile::Asset {
        crate::profile::Asset {
            name: "",
            address,
            decimals: 6,
            approve_from_zero,
            for_tests: false,
        }
    }
    ChainProfile {
        assets: &[asset(ETH, false), asset(TOKEN, true), asset(USUAL_TOKEN, false)],
        ..PROFILE
    }
};

/// Calls `check` with every combination of times around `open_by` and says whether there are new blocks, before there
/// is an escrow.
fn before_the_opening(record: &Record, mut check: impl FnMut(EvmView, u64)) {
    let near = |moment: u64| [moment - 1, moment, moment + 1];
    let clocks = [
        vec![OPEN_BY - 1800],
        near(OPEN_BY - 300).into(),
        near(OPEN_BY).into(),
    ]
    .concat();
    for clock in clocks {
        for difference in [-601, -600, -1, 0, 1, 600, 601] {
            let time = clock.checked_add_signed(difference).unwrap();
            for fixed in [time - 900, OPEN_BY, OPEN_BY + 1] {
                if fixed > time {
                    continue;
                }
                for alive in [Some(true), Some(false), None] {
                    let at = |time| snapshot(record, EscrowState::None, time - OPENED.min(time), false);
                    let evm = EvmView {
                        chain_id: ARBITRUM_ONE,
                        latest: Snapshot { time, ..at(time) },
                        fixed: Snapshot {
                            time: fixed,
                            ..at(fixed)
                        },
                        alive,
                        ethereum: Some(EthereumView {
                            time: clock,
                            gas_price: 1,
                            nonce: 0,
                            eth: u128::MAX,
                        }),
                        gas_price: 2,
                        data_gas: 1000,
                        nonce: 0,
                        eth: 0,
                        asset: 0,
                        allowance: 0,
                        payable: true,
                    };
                    check(evm, clock);
                }
            }
        }
    }
}

#[test]
fn the_buyer_opens_the_escrow_only_in_time_and_with_enough_money() {
    // Five times the price of the full gas limits. Arbitrum's part for Ethereum counts five times, too.
    const FEES: u128 = (2_000_000 + 300_000 + 2_000_000 + 1_500_000 + 4 * 5 * 1000) * 2 * 5;
    let mut sent = [0; 3];
    for asset in [ETH, TOKEN, USUAL_TOKEN] {
        for history in [vec![], vec![Call::Approve(1000)], vec![Call::Open]] {
            let begun = history.contains(&Call::Open);
            let record = agreed(Role::Buyer, asset, history.into_iter().map(signed));
            let least = if asset == ETH {
                (FEES + 1000, 0)
            } else {
                (FEES, 1000)
            };
            let purses = [
                (least, true),
                ((least.0 - 1, u128::MAX), false),
                ((u128::MAX, least.1.max(1) - 1), asset == ETH),
            ];
            before_the_opening(&record, |evm, clock| {
                for (((eth, tokens), enough), allowance) in purses
                    .iter()
                    .flat_map(|purse| [0, 5, 999, 1000, 1001].map(|a| (*purse, a)))
                {
                    let nodes = [(None, true), (OMB[1], true), (OMB[2], true), (OMB[1], false)];
                    for (omb, factory) in nodes {
                        let mut evm = EvmView {
                            eth,
                            asset: tokens,
                            allowance,
                            ..evm.clone()
                        };
                        // Only a factory that nobody can undo any more counts.
                        evm.fixed.factory = factory;
                        let what =
                            format!("{asset:?}, begun {begun}, enough {enough}, {evm:?}, {clock}, {omb:?}");
                        let now = clock.max(evm.latest.time);
                        let over = evm.fixed.time > OPEN_BY || (!begun && now + 300 > OPEN_BY);
                        let prepared = omb.is_some_and(|omb| omb.in_time)
                            && evm.alive == Some(true)
                            && clock.abs_diff(evm.latest.time) <= 600
                            && enough;
                        let expected = if asset == ETH || allowance >= 1000 {
                            Call::Open
                        } else if asset == TOKEN && allowance != 0 {
                            Call::Approve(0)
                        } else {
                            Call::Approve(1000)
                        };
                        let view = View {
                            clock,
                            evm: Some(evm),
                            omb,
                        };
                        match next(&record, &view, &WITH_TOKENS) {
                            Next::Save(Entry::Finished(Outcome::NothingPaid)) => assert!(over, "{what}"),
                            Next::Send {
                                call,
                                directly: true,
                                through_ethereum: None,
                            } => {
                                assert!(!over && if begun { now <= OPEN_BY } else { prepared }, "{what}");
                                assert!(factory, "{what}");
                                assert_eq!(call, expected, "{what}");
                                sent[[Call::Open, Call::Approve(0), Call::Approve(1000)]
                                    .iter()
                                    .position(|c| *c == call)
                                    .unwrap()] += 1;
                            }
                            Next::Wait(Waiting::Factory) => assert!(!factory && !over, "{what}"),
                            Next::Wait(_) => {
                                assert!(!over && if begun { now > OPEN_BY } else { !prepared }, "{what}")
                            }
                            other => panic!("{other:?} in {what}"),
                        }
                    }
                }
            });
        }
    }
    assert!(sent.iter().all(|n| *n > 100), "{sent:?}");
}

#[test]
fn the_seller_waits_until_nobody_can_open_the_escrow_any_more() {
    for paid in [false, true] {
        let mut entries = vec![];
        if paid {
            // The chain has undone something final. That should never happen, but these OMB are still out.
            entries = vec![Entry::Opened { at: OPENED }, payment(), Entry::PaymentOut];
        }
        let record = agreed(Role::Seller, ETH, entries);
        before_the_opening(&record, |evm, clock| {
            let over = evm.fixed.time > OPEN_BY && !paid;
            let view = View {
                clock,
                evm: Some(evm),
                omb: OMB[1],
            };
            match next(&record, &view, &PROFILE) {
                Next::Save(Entry::Finished(Outcome::NothingPaid)) => assert!(over, "{view:?}"),
                Next::Wait(Waiting::Opening) => assert!(!over, "{view:?}"),
                other => panic!("{other:?} in {view:?}"),
            }
        });
    }
}

#[test]
fn an_escrow_that_opened_too_late_gets_no_omb() {
    for (late, pays) in [(0, true), (1, false)] {
        let at = OPEN_BY + late;
        let record = agreed(Role::Seller, ETH, [Entry::Opened { at }]);
        let block = Snapshot {
            opened_at: at,
            ..snapshot(&record, EscrowState::Open, 600, false)
        };
        let evm = EvmView {
            chain_id: ARBITRUM_ONE,
            latest: block.clone(),
            fixed: block,
            alive: Some(true),
            ethereum: None,
            gas_price: 1,
            data_gas: 0,
            nonce: 0,
            eth: u128::MAX,
            asset: 0,
            allowance: 0,
            payable: true,
        };
        let view = View {
            clock: OPENED + 600,
            evm: Some(evm),
            omb: OMB[1],
        };
        match next(&record, &view, &PROFILE) {
            Next::MakePayment => assert!(pays),
            Next::Save(Entry::Finished(Outcome::NothingPaid)) => assert!(!pays),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_payment_is_judged_by_all_its_features() {
    let at = |blocks_after| InBlock {
        height: 100,
        blocks_after,
    };
    let good = Incoming {
        amount: 5000,
        unlock_time: 0,
        coinbase: false,
        block: Some(at(20)),
    };
    let view = |incoming: &[Incoming], fixed| OmbView::new(incoming, 5000, 20, fixed, true);
    let nothing = OmbView {
        arrival: Arrival::Missing,
        empty: true,
        in_a_block: false,
        in_time: true,
    };
    assert_eq!(view(&[], Fixed::NoSigners), nothing);
    for (block, fixed, arrival) in [
        (None, Fixed::NoSigners, Arrival::Pool),
        (Some(at(0)), Fixed::NoSigners, Arrival::Block),
        (Some(at(19)), Fixed::NoSigners, Arrival::Block),
        (Some(at(20)), Fixed::NoSigners, Arrival::Final),
        // Even a final block needs the agreed confirmations.
        (Some(at(19)), Fixed::UpTo(1000), Arrival::Block),
        (Some(at(20)), Fixed::UpTo(99), Arrival::Confirmed),
        (Some(at(20)), Fixed::UpTo(100), Arrival::Final),
        (Some(at(20)), Fixed::UpTo(101), Arrival::Final),
        (Some(at(u32::MAX)), Fixed::Unknown, Arrival::Confirmed),
        (Some(at(19)), Fixed::Unknown, Arrival::Block),
        (None, Fixed::Unknown, Arrival::Pool),
    ] {
        let expected = OmbView {
            arrival,
            empty: false,
            in_a_block: block.is_some(),
            in_time: true,
        };
        assert_eq!(view(&[Incoming { block, ..good }], fixed), expected, "{fixed:?}");
    }
    for wrong in [
        Incoming { amount: 4999, ..good },
        Incoming { amount: 5001, ..good },
        Incoming {
            unlock_time: 1,
            ..good
        },
        Incoming {
            coinbase: true,
            ..good
        },
    ] {
        let useless = OmbView {
            empty: false,
            in_a_block: true,
            ..nothing
        };
        assert_eq!(view(&[wrong], Fixed::NoSigners), useless);
        // Something else at the address does not disturb the right payment.
        for both in [[wrong, good], [good, wrong]] {
            assert_eq!(view(&both, Fixed::NoSigners).arrival, Arrival::Final);
        }
    }
    // If the agreed amount has come more than once, the first one counts.
    let young = Incoming {
        block: Some(InBlock {
            height: 117,
            blocks_after: 3,
        }),
        ..good
    };
    assert_eq!(
        view(&[young, good, young], Fixed::UpTo(100)).arrival,
        Arrival::Final
    );
}

#[test]
fn the_signers_are_at_work_if_their_last_block_is_not_old() {
    // A chain with 1000 blocks ends at height 999.
    for (blocks, fixed, at_work) in [
        (1000, Fixed::UpTo(968), false),
        (1000, Fixed::UpTo(969), true),
        (1000, Fixed::UpTo(999), true),
        (1000, Fixed::Unknown, false),
        (1000, Fixed::NoSigners, true),
        (1, Fixed::UpTo(0), true),
        (31, Fixed::UpTo(0), true),
        (32, Fixed::UpTo(0), false),
        (1, Fixed::Unknown, false),
    ] {
        assert_eq!(fixed.keeps_up(blocks), at_work, "{blocks} {fixed:?}");
        // The user gets to see the same.
        let node = OmbreNode {
            nettype: "testnet".into(),
            genesis: [0; 32],
            height: blocks,
            synchronized: true,
        };
        let shown = match fixed {
            Fixed::UpTo(height) => node.is_settled(Some(height)),
            Fixed::NoSigners => node.is_settled(None),
            Fixed::Unknown => false,
        };
        assert_eq!(shown, at_work);
    }
}
