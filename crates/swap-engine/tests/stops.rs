// SPDX-License-Identifier: BSD-3-Clause
//! Programs that are killed at any moment, or that do not run for hours.
//!
//! A program can only be seen from outside when it asks a node or a wallet for something. So it is killed before and
//! after every single one of these calls. After that, only its journal is left.

mod sim;
use sim::evm::TOKEN;
use sim::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use swap_engine::*;
use swap_keys::Role;

const MINUTE: u64 = 60;

/// What happens in the world of a test, and who is there.
type Story = fn(u64, &mut Pair) -> [bool; 2];

/// Each story with the end that it has if nobody is killed.
const STORIES: [(&str, Story, [Outcome; 2]); 6] = [
    ("everything goes well", |_, _| [true, true], [Outcome::Swapped; 2]),
    (
        "the buyer comes back after T1",
        |age, _| [!(5 * MINUTE..31 * HOUR).contains(&age), true],
        [Outcome::Swapped; 2],
    ),
    (
        "the seller comes back after T2",
        |age, _| [true, !(20 * MINUTE..57 * HOUR).contains(&age)],
        [Outcome::Returned; 2],
    ),
    (
        "Ombre is too slow",
        |_, pair| {
            pair.world.borrow_mut().ombre.block_time = 14 * MINUTE;
            [true, true]
        },
        [Outcome::Returned; 2],
    ),
    (
        "Arbitrum stops after the OMB payment",
        |age, pair| {
            pair.world.borrow_mut().evm.stopped = age >= 20 * MINUTE;
            [true, true]
        },
        [Outcome::Swapped; 2],
    ),
    (
        "the token is paused",
        |age, pair| {
            pair.world.borrow_mut().evm.paused = (30 * MINUTE..5 * HOUR).contains(&age);
            [true, true]
        },
        [Outcome::Swapped; 2],
    ),
];

/// Runs a story until both sides are done, and calls `watch` after each minute of it.
fn tell(pair: &mut Pair, story: Story, mut watch: impl FnMut(&Pair)) {
    for age in times(0, 90 * HOUR) {
        pair.run(age, age, story);
        watch(pair);
        if pair.outcomes().iter().all(Option::is_some) {
            break;
        }
    }
}

/// The moments of a story at which the programs are killed: all of those in the minutes in which something new
/// happens, and every hundredth one while the programs only wait.
fn moments(name: &str, story: Story, expected: [Outcome; 2]) -> Vec<(usize, u32)> {
    let mut pair = Pair::new(TOKEN);
    let programs = |pair: &Pair| {
        [&pair.buyer, &pair.seller].map(|p| {
            let killer = &p.node.killer;
            (killer.calls.get(), (p.saved, killer.deeds.borrow().len()))
        })
    };
    let begin = programs(&pair);
    let (mut last, mut found) = (begin, Vec::new());
    tell(&mut pair, story, |pair| {
        let now = programs(pair);
        for side in 0..2 {
            let ((from, before), (to, after)) = (last[side], now[side]);
            let new = (from..to).filter(|call| before != after || call % 101 == 0);
            found.extend(new.map(|call| (side, call - begin[side].0)));
        }
        last = now;
    });
    assert_eq!(pair.outcomes(), expected.map(Some), "{name}");
    pair.assert_fair(name);
    found
}

#[test]
fn a_kill_at_every_moment_changes_nothing() {
    for (name, story, expected) in STORIES {
        let moments = moments(name, story, expected);
        assert!(moments.len() > 150, "{name}: only {} moments", moments.len());
        on_all_processors(&moments, |(side, moment)| {
            let mut pair = Pair::new(TOKEN);
            let killer = [&pair.buyer, &pair.seller][*side].node.killer.clone();
            killer.left.set(Some(*moment));
            tell(&mut pair, story, |_| {});
            let when = format!("{name}, side {side}, moment {moment}");
            assert_eq!(pair.buyer.killed + pair.seller.killed, 1, "{when}");
            assert_eq!(pair.outcomes(), expected.map(Some), "{when}");
            pair.assert_fair(&when);
        });
        println!("{name}: killed at {} moments", moments.len());
    }
}

#[test]
fn a_program_that_is_killed_all_the_time() {
    // Both programs die after a few calls, again and again. They need more time, but nothing else changes.
    for calls in 12..40 {
        let mut pair = Pair::new(TOKEN);
        for age in times(0, 90 * HOUR) {
            pair.buyer.node.killer.left.set(Some(calls));
            pair.seller.node.killer.left.set(Some(calls + 1));
            pair.run(age, age, |_, _| [true, true]);
        }
        pair.assert_fair(&format!("killed after {calls} calls"));
        assert_eq!(
            pair.outcomes(),
            [Some(Outcome::Swapped); 2],
            "killed after {calls} calls"
        );
    }
}

#[test]
fn a_kill_at_every_moment_of_the_talk() {
    let mut both_agreed = 0;
    for taker_role in [Role::Buyer, Role::Seller] {
        for victim in 0..2 {
            for moment in 0.. {
                let world = World::new();
                let mut buyer = Program::new(&world, Role::Buyer);
                let mut seller = Program::new(&world, Role::Seller);
                let (maker, taker) = match taker_role {
                    Role::Buyer => (&mut seller, &mut buyer),
                    Role::Seller => (&mut buyer, &mut seller),
                };
                let killer = [&maker, &taker][victim].node.killer.clone();
                killer.left.set(Some(moment));
                let talk = AssertUnwindSafe(|| sim::talk(maker, taker, taker_role, trade(ETH)));
                let over = catch_unwind(talk).is_ok();
                if over {
                    assert!(moment > 8, "the talk needs the nodes more often");
                    break;
                }
                // One side starts again, and for the other one the connection is broken. Then time goes on.
                [&mut *maker, &mut *taker][victim].restart();
                for age in times(0, 4 * HOUR) {
                    world.borrow_mut().advance(START + age);
                    buyer.work();
                    seller.work();
                }
                for program in [&buyer, &seller] {
                    let engine = program.engine.as_ref().unwrap();
                    assert!(engine.unfinished().is_empty(), "side {victim}, moment {moment}");
                    both_agreed += u32::from(engine.swap(SwapId(1)).is_some());
                }
                let world = world.borrow();
                assert_eq!((world.omb_change("buyer"), world.omb_change("seller")), (0, 0));
                assert_eq!(
                    (world.asset_change(BUYER, ETH), world.asset_change(SELLER, ETH)),
                    (0, 0)
                );
            }
        }
    }
    assert!(
        both_agreed > 0,
        "some of these talks came far enough for a journal entry"
    );
}

// ---------------------------------------------------------------------- Every pattern of presence and absence

/// Every minute around the deadlines, and every 20 minutes otherwise.
fn coarse_times(to: u64) -> impl Iterator<Item = u64> {
    const DEADLINES: [u64; 12] = [0, 25, 60, 90, 100, 240, 270, 1320, 1800, 1830, 2880, 3360];
    (0..=to / 60)
        .filter(|m| m.is_multiple_of(20) || DEADLINES.iter().any(|d| m.abs_diff(*d) <= 3))
        .map(|m| m * 60)
}

/// The hours between two deadlines. A program runs in some of them. In the last one, everybody comes back.
const WINDOWS: [(u64, u64); 7] = [
    (0, 90),
    (90, 100),
    (100, 270),
    (270, 1320),
    (1320, 1800),
    (1800, 2880),
    (2880, 3360),
];

fn present(pattern: u32, age: u64) -> bool {
    let window = WINDOWS
        .iter()
        .position(|(from, to)| (*from..*to).contains(&(age / MINUTE)));
    window.is_none_or(|window| pattern >> window & 1 == 1)
}

/// When a dishonest seller pays, in minutes, and how much.
const PAYMENTS: [Option<(u64, u64)>; 7] = [
    None,
    Some((18, OMB)),
    Some((89, OMB)),
    Some((235, OMB)),
    Some((1500, OMB)),
    Some((1795, OMB)),
    Some((18, OMB / 2)),
];

#[test]
fn a_buyer_who_comes_back_before_t1_loses_nothing() {
    let losses = std::sync::atomic::AtomicU32::new(0);
    let patterns: Vec<u32> = (0..1 << WINDOWS.len()).collect();
    on_all_processors(&patterns, |&pattern| {
        // The buyer opens the escrow in the first minutes. If nothing has come by minute 100, it is time to refund.
        let in_time = (100..1800).any(|minute| present(pattern, minute * MINUTE));
        for (number, payment) in PAYMENTS.into_iter().enumerate() {
            for claim_at in [0, 3359] {
                let mut duel = Duel::new(Role::Seller, ETH);
                for age in coarse_times(90 * HOUR) {
                    duel.run(age, age, |age, world, seller| {
                        if payment.is_some_and(|(minute, _)| age == minute * MINUTE) {
                            world.ombre.pay_now("seller", &seller.address, payment.unwrap().1);
                        }
                        // The claim is sent again and again, from now on or at the very last moment.
                        let state = seller.state(world);
                        let turn =
                            state == EscrowState::Ready || (state == EscrowState::Open && age >= 30 * HOUR);
                        if turn && age >= claim_at * MINUTE {
                            seller.call(world, Call::Claim);
                        }
                        seller.steal(world);
                        age < 5 * MINUTE || present(pattern, age)
                    });
                }
                let (asset, omb) = duel.change();
                let when =
                    format!("pattern {pattern:07b}, payment {number}, claim at {claim_at}: {asset} {omb}");
                match duel.outcome() {
                    Some(Outcome::Swapped) => assert_eq!((asset, omb), SWAPPED[0], "{when}"),
                    Some(Outcome::Returned) => assert_eq!((asset, omb), (0, 0), "{when}"),
                    Some(Outcome::Lost) => {
                        assert!(!in_time, "{when}");
                        assert_eq!(asset, -(PRICE as i128), "{when}");
                        losses.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    other => panic!("{when}: {other:?}"),
                }
            }
        }
    });
    let losses = losses.into_inner();
    assert!(
        losses > 0,
        "a buyer who stays away for too long can lose the payment, and only then"
    );
}

/// What a dishonest buyer does: `ready` and `refund` in these minutes. The escrow opens in minute 1, so T1 is in minute
/// 1801 and T2 in minute 3361.
const TRICKS: [(Option<u64>, Option<u64>); 10] = [
    (None, None),
    (None, Some(30)),
    (None, Some(100)),
    (None, Some(1800)),
    (None, Some(3361)),
    (None, Some(3360)),
    (Some(60), Some(3361)),
    (Some(60), Some(61)),
    (Some(1800), Some(3361)),
    (Some(1800), None),
];

#[test]
fn a_seller_never_loses_both() {
    let locked = std::sync::atomic::AtomicU32::new(0);
    let patterns: Vec<u32> = (0..1 << WINDOWS.len()).collect();
    on_all_processors(&patterns, |&pattern| {
        for (number, (ready, refund)) in TRICKS.into_iter().enumerate() {
            let mut duel = Duel::new(Role::Buyer, TOKEN);
            for age in coarse_times(70 * HOUR) {
                duel.run(age, age, |age, world, buyer| {
                    let now = |minute: Option<u64>| minute.is_some_and(|minute| age == minute * MINUTE);
                    if age == MINUTE {
                        buyer.open(world);
                    }
                    if now(ready) {
                        buyer.call(world, Call::Ready);
                    }
                    if now(refund) {
                        buyer.call(world, Call::Refund);
                    }
                    buyer.steal(world);
                    age < 25 * MINUTE || present(pattern, age)
                });
            }
            let world = duel.world.borrow();
            let when = format!("pattern {pattern:07b}, trick {number}: {:?}", duel.change());
            match duel.outcome() {
                Some(Outcome::Swapped) => assert_eq!(duel.change(), SWAPPED[1], "{when}"),
                Some(Outcome::Returned) => assert_eq!(duel.change(), (0, 0), "{when}"),
                None => {
                    // The seller has missed the claim, and the buyer has not taken the payment back. Then the OMB wait
                    // for the buyer, and so does the payment.
                    assert_eq!(world.ombre.owned(&duel.cheater.address), OMB, "{when}");
                    assert_eq!(duel.cheater.escrow(&world).unwrap().balance, PRICE, "{when}");
                    locked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                other => panic!("{when}: {other:?}"),
            }
        }
    });
    assert!(locked.into_inner() > 0);
}

/// The strongest promise of section 6: whoever acts before the safe deadline needs nothing from Arbitrum.
#[test]
fn before_the_safe_deadline_no_outage_matters() {
    const STEPS: [u64; 11] = [16, 18, 45, 90, 100, 240, 600, 1500, 1790, 1801, 2500];
    let mut outages = Vec::new();
    for from in STEPS {
        let later = STEPS.into_iter().chain([10_000]).filter(|to| *to > from);
        outages.extend(later.flat_map(|to| [(from, to, 0), (from, to, HOUR as i64)]));
    }
    on_all_processors(&outages, |&(from, to, ahead)| {
        for (number, payment) in PAYMENTS.into_iter().enumerate() {
            let mut duel = Duel::new(Role::Seller, ETH);
            for age in coarse_times(120 * HOUR) {
                duel.run(age, age, |age, world, seller| {
                    let minute = age / MINUTE;
                    world.evm.stopped = (from..to).contains(&minute);
                    world.evm.ahead = if minute > 10 { ahead } else { 0 };
                    if payment.is_some_and(|(at, _)| minute == at) {
                        world.ombre.pay_now("seller", &seller.address, payment.unwrap().1);
                    }
                    // The seller can use Ethereum, too.
                    if minute.is_multiple_of(100)
                        && minute >= 1700
                        && seller.state(world) == EscrowState::Open
                    {
                        seller.call(world, Call::Claim);
                        let last = world.evm.txs.len() - 1;
                        world.evm.send_through_ethereum(last);
                    }
                    seller.steal(world);
                    true
                });
                if duel.outcome().is_some() {
                    break;
                }
            }
            let when = format!("outage {from} to {to}, clock {ahead}, payment {number}");
            match duel.outcome() {
                Some(Outcome::Swapped) => assert_eq!(duel.change(), SWAPPED[0], "{when}"),
                Some(Outcome::Returned) => assert_eq!(duel.change(), (0, 0), "{when}"),
                other => panic!("{when}: {other:?} {:?}", duel.change()),
            }
        }
    });
}
