// SPDX-License-Identifier: BSD-3-Clause
//! The issuer of a token freezes the escrow or takes the payment away.

mod sim;
use sim::evm::{Escrow, TOKEN};
use sim::*;
use swap_engine::*;
use swap_keys::Role;

const MINUTE: u64 = 60;
const BOTH: [bool; 2] = [true, true];

/// Lets the issuer of the token do something to the only escrow.
fn issuer(world: &mut World, mut act: impl FnMut(&mut Escrow)) {
    let evm = &mut world.evm;
    for state in [&mut evm.latest, &mut evm.fixed] {
        state.escrows.values_mut().for_each(&mut act);
    }
}

fn freeze(on: bool) -> impl FnMut(&mut Escrow) {
    move |escrow| escrow.frozen = on
}

fn claims(pair: &Pair) -> usize {
    let record = pair.seller.engine.as_ref().unwrap().swap(pair.ids[1]).unwrap();
    let claims = record.transactions().iter().filter(|tx| tx.call == Call::Claim);
    claims.count()
}

#[test]
fn nobody_gives_a_secret_for_a_payment_that_cannot_leave() {
    // The issuer freezes the escrow, takes all of it, or takes a part of it, when the OMB are on their way already. The
    // seller does not claim then. After T2, the buyer's program takes the rest back, and the seller gets the OMB.
    type Act = (&'static str, fn(&mut Escrow), i128);
    let acts: [Act; 3] = [
        ("frozen", |escrow| escrow.frozen = true, 0),
        ("taken", |escrow| escrow.balance = 0, 0),
        ("a part is taken", |escrow| escrow.balance = 1, 1),
    ];
    for (what, act, back) in acts {
        for minute in [25, 35, 41, 50] {
            let mut pair = Pair::new(TOKEN);
            pair.run(0, 50 * HOUR, |age, pair| {
                if age == minute * MINUTE {
                    issuer(&mut pair.world.borrow_mut(), act);
                }
                BOTH
            });
            let what = format!("{what} after {minute} minutes");
            assert_eq!(claims(&pair), 0, "{what}");
            assert_eq!(pair.outcomes(), [None, None], "{what}");
            pair.run(50 * HOUR, 60 * HOUR, |_, _| BOTH);
            let [buyer, seller] = pair.changes();
            assert_eq!(seller, (0, 0), "{what}");
            assert_eq!(buyer, (back - PRICE as i128, 0), "{what}");
            assert_eq!(pair.outcomes()[1], Some(Outcome::Returned), "{what}");
        }
    }
}

#[test]
fn what_the_seller_waits_for_is_clear() {
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 2 * HOUR, |age, pair| {
        if age == 35 * MINUTE {
            issuer(&mut pair.world.borrow_mut(), freeze(true));
        }
        BOTH
    });
    assert_eq!(pair.seller.waits_for(), Waiting::Frozen);
    assert_eq!(pair.buyer.waits_for(), Waiting::Claim);
    // The issuer lets it go in time.
    issuer(&mut pair.world.borrow_mut(), freeze(false));
    pair.run(2 * HOUR, 3 * HOUR, |_, _| BOTH);
    pair.assert_fair("free again");
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn after_the_last_moment_a_free_escrow_is_too_late() {
    // In the last eight hours before T2, no claim goes out, even if the escrow can pay again.
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 60 * HOUR, |age, pair| {
        let frozen = (35 * MINUTE..48 * HOUR + 600).contains(&age);
        issuer(&mut pair.world.borrow_mut(), freeze(frozen));
        if age == 50 * HOUR {
            assert_eq!(pair.seller.waits_for(), Waiting::Refund);
        }
        BOTH
    });
    assert_eq!(claims(&pair), 0);
    pair.assert_fair("too late");
    assert_eq!(pair.changes(), NOTHING);
}

#[test]
fn a_seller_does_not_pay_for_a_frozen_escrow() {
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 3 * HOUR, |age, pair| {
        if age == 5 * MINUTE {
            issuer(&mut pair.world.borrow_mut(), freeze(true));
        }
        if age == HOUR {
            assert_eq!(pair.seller.waits_for(), Waiting::Frozen);
        }
        BOTH
    });
    assert!(pair.world.borrow().ombre.txs.is_empty(), "no OMB were sent");
    assert_eq!(pair.outcomes(), [None, Some(Outcome::NothingPaid)]);
    // The buyer has taken the payment back, but it cannot leave the escrow.
    assert_eq!(pair.buyer.waits_for(), Waiting::NextTry(Call::Payout));
}

#[test]
fn a_swap_can_be_given_up_and_taken_up_again() {
    // The seller has claimed when the issuer freezes the escrow. So the buyer has the OMB, and the payment is stuck.
    let mut pair = Pair::new(TOKEN);
    let id = pair.ids[1];
    let give_up = |program: &mut Program| program.with(|engine, chains| engine.give_up(id, chains));
    let resume = |program: &mut Program| program.with(|engine, chains| engine.resume(id, chains.clock));
    assert_eq!(give_up(&mut pair.seller), Err(EngineError::StillGoing));
    let mut early = 0;
    pair.run(0, 3 * HOUR, |_, pair| {
        let claimed = claims(pair) > 0;
        {
            let mut world = pair.world.borrow_mut();
            world.evm.ignored.clear();
            if claimed {
                issuer(&mut world, freeze(true));
            } else {
                world.evm.ignored.insert(SELLER);
            }
        }
        // As long as it is not certain that the payment belongs to this side, the program goes on.
        if pair
            .world
            .borrow()
            .evm
            .fixed
            .escrows
            .values()
            .all(|e| e.state != EscrowState::Claimed)
        {
            assert_eq!(give_up(&mut pair.seller), Err(EngineError::StillGoing));
            early += u32::from(claimed);
        }
        BOTH
    });
    assert!(early > 5, "{early}");
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped), None]);
    assert_eq!(resume(&mut pair.seller), Err(EngineError::NotGivenUp));

    // A node that does not answer cannot say whether it is time to give up.
    pair.world.borrow_mut().evm.silent.insert(SELLER);
    let error = give_up(&mut pair.seller).unwrap_err();
    assert!(matches!(error, EngineError::NoAnswer(_)), "{error}");
    pair.world.borrow_mut().evm.silent.clear();
    assert_eq!(give_up(&mut pair.seller), Ok(()));
    assert_eq!(give_up(&mut pair.seller), Err(EngineError::StillGoing));
    pair.seller.restart();
    assert_eq!(pair.outcomes()[1], Some(Outcome::Unpaid));
    let engine = pair.seller.engine.as_ref().unwrap();
    assert!(
        engine.unfinished().is_empty() && !engine.uses(&SELLER),
        "the account is free"
    );
    pair.run(3 * HOUR, 4 * HOUR, |_, _| BOTH);
    let tries = |pair: &Pair| {
        let engine = pair.seller.engine.as_ref().unwrap();
        engine.swap(id).unwrap().transactions().len()
    };
    let before = tries(&pair);

    // Months later, the escrow can pay again.
    issuer(&mut pair.world.borrow_mut(), freeze(false));
    pair.run(100 * HOUR, 101 * HOUR, |_, _| BOTH);
    assert_eq!(tries(&pair), before);
    assert_eq!(resume(&mut pair.seller), Ok(()));
    pair.seller.restart();
    pair.run(101 * HOUR, 102 * HOUR, |_, _| BOTH);
    assert_eq!(tries(&pair), before + 1);
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
    assert_eq!(give_up(&mut pair.seller), Err(EngineError::StillGoing));
    assert_eq!(resume(&mut pair.seller), Err(EngineError::NotGivenUp));
}

#[test]
fn an_account_that_is_in_use_again_stops_nothing() {
    // The buyer has taken the payment back, and the issuer has taken it away. The buyer gives up and begins another
    // swap with the same account. Until that is over, the old one cannot go on.
    let mut pair = Pair::new(TOKEN);
    let id = pair.ids[0];
    pair.run(0, 4 * HOUR, |age, pair| {
        if age == 90 * MINUTE {
            issuer(&mut pair.world.borrow_mut(), |escrow| escrow.balance = 0);
        }
        [true, age >= 3 * HOUR]
    });
    assert_eq!(pair.buyer.waits_for(), Waiting::Frozen);
    let record = |pair: &Pair| {
        let engine = pair.buyer.engine.as_ref().unwrap();
        let calls = engine.swap(id).unwrap().transactions().iter().map(|tx| tx.call);
        calls.filter(|call| *call == Call::Payout).count()
    };
    assert_eq!(record(&pair), 0, "an empty escrow needs no other try");
    let resume = |program: &mut Program| program.with(|engine, chains| engine.resume(id, chains.clock));
    assert_eq!(
        pair.buyer.with(|engine, chains| engine.give_up(id, chains)),
        Ok(())
    );
    let [_, other] = talk(&mut pair.seller, &mut pair.buyer, Role::Buyer, trade(ETH));
    assert_eq!(resume(&mut pair.buyer), Err(EngineError::AccountInUse));
    pair.run(4 * HOUR, 6 * HOUR, |_, _| BOTH);
    assert_eq!(pair.buyer.outcome(other), Some(Outcome::Swapped));
    assert_eq!(resume(&mut pair.buyer), Ok(()));
}
