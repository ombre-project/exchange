// SPDX-License-Identifier: BSD-3-Clause
//! The networks and nodes do not work as they should, or work against one side.

mod sim;
use sim::evm::TOKEN;
use sim::*;
use swap_engine::*;
use swap_keys::Role;

const MINUTE: u64 = 60;

fn minutes(from: u64, to: u64) -> std::ops::Range<u64> {
    from * MINUTE..to * MINUTE
}

/// How many transactions of each kind a program has signed.
fn signed(program: &Program, id: SwapId, call: Call) -> usize {
    let record = program.engine.as_ref().unwrap().swap(id).unwrap();
    record.transactions().iter().filter(|tx| tx.call == call).count()
}

// ---------------------------------------------------------------------------- Arbitrum stops or ignores a side

#[test]
fn arbitrum_stops_for_eight_hours_at_any_time() {
    // Whenever the outage begins, nobody loses anything. Without a second outage, everything is over after T2.
    for start in (0..60)
        .chain((60..600).step_by(30))
        .chain((600..3600).step_by(300))
    {
        let mut pair = Pair::new(TOKEN);
        pair.run(0, 72 * HOUR, |age, pair| {
            pair.world.borrow_mut().evm.stopped = minutes(start, start + 480).contains(&age);
            [true, true]
        });
        pair.assert_fair(&format!("outage after {start} minutes"));
    }
}

#[test]
fn arbitrum_never_works_again() {
    // Everything can be forced in through Ethereum. The outage begins when the OMB are on their way.
    for start in [16, 25, 40, 45, 60] {
        let mut pair = Pair::new(ETH);
        pair.run(0, 120 * HOUR, |age, pair| {
            pair.world.borrow_mut().evm.stopped = age >= start * MINUTE;
            [true, true]
        });
        pair.assert_fair(&format!("outage after {start} minutes"));
    }
}

#[test]
fn the_sequencer_ignores_the_buyer() {
    // The seller has not paid and works together with the sequencer. The buyer's refund gets in before T1 all the same.
    let mut duel = Duel::new(Role::Seller, ETH);
    duel.run(0, 40 * HOUR, |age, world, seller| {
        if age >= 10 * MINUTE {
            world.evm.ignored.insert(BUYER);
            world.evm.ahead = HOUR as i64; // as far as a sequencer can go
        }
        if seller.state(world) == EscrowState::Open {
            seller.call(world, Call::Claim); // works only from T1 on
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn the_sequencer_ignores_a_buyer_whose_payment_has_come() {
    // The blocks are so slow that the buyer decides at the last moment: after four hours. The refund is out then, and
    // it must get in before T1, because otherwise the seller has both halves of the key.
    let mut duel = Duel::new(Role::Seller, TOKEN);
    duel.run(0, 40 * HOUR, |age, world, seller| {
        world.ombre.block_time = 13 * MINUTE;
        if age == 80 * MINUTE {
            world.ombre.pay_now("seller", &seller.address, OMB);
        }
        if age >= 10 * MINUTE {
            world.evm.ignored.insert(BUYER);
            world.evm.ahead = HOUR as i64;
        }
        if seller.state(world) == EscrowState::Open {
            seller.call(world, Call::Claim);
        }
        seller.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn an_opening_that_was_kept_back_fails() {
    // The sequencer ignores the buyer until the buyer's program has given up. Then it puts the old transaction into a
    // block. If that opened the escrow, nobody would watch over the payment any more.
    let mut pair = Pair::new(ETH);
    pair.run(0, 4 * HOUR, |age, pair| {
        let evm = &mut pair.world.borrow_mut().evm;
        if age == 0 {
            evm.ignored.insert(BUYER);
        }
        if age == 2 * HOUR {
            evm.ignored.clear();
            let opening = evm.txs.iter().position(|tx| tx.call == Call::Open);
            evm.send(opening.unwrap());
            assert_eq!(evm.latest.accounts[&BUYER].nonce, 1, "now it is in a block");
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::NothingPaid); 2]);
    assert_eq!(pair.changes(), NOTHING);
}

#[test]
fn an_opening_in_a_block_from_yesterday_fails() {
    // The sequencer has not written anything to Ethereum for 20 hours, so it can still undo all these blocks and date
    // the next ones back. An escrow that opened there would have most of T1 behind it.
    let mut pair = Pair::new(ETH);
    pair.world.borrow_mut().evm.fixed_time = START - 20 * HOUR;
    pair.run(0, 3 * HOUR, |age, pair| {
        let evm = &mut pair.world.borrow_mut().evm;
        evm.withholds = age <= MINUTE;
        evm.ahead = 0;
        if age == MINUTE {
            let undone = evm.undo();
            evm.ahead = -(20 * HOUR as i64);
            undone.into_iter().for_each(|opening| evm.send(opening));
            assert_eq!(evm.latest.accounts[&BUYER].nonce, 1, "it is in another block");
            assert!(evm.latest.escrows.is_empty());
        }
        [true, true]
    });
    // The program tries it again, and the swap goes on as usual.
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn the_way_through_ethereum_begins_in_time() {
    // The buyer comes back after the payment has come, and the sequencer ignores the buyer. Usually, the program waits
    // for ten minutes before it goes through Ethereum. But that way is only safe until minute 270. In the last ten
    // minutes before that, one minute without an answer is enough.
    let first_way_through_ethereum = |back: u64, change: fn(&mut World)| {
        let mut pair = Pair::new(ETH);
        let mut first = None;
        pair.run(0, 80 * HOUR, |age, pair| {
            if age == 30 * MINUTE {
                change(&mut pair.world.borrow_mut());
            }
            let deeds = pair.buyer.node.killer.deeds.borrow();
            let through_ethereum = |deed: &Deed| matches!(deed, Deed::SendThroughEthereum(_));
            if first.is_none() && deeds.iter().any(through_ethereum) {
                first = Some(age / MINUTE - 1); // it was at the moment before this one
            }
            [age <= 5 * MINUTE || age >= back * MINUTE, true]
        });
        pair.assert_fair(&format!("back after {back} minutes"));
        first
    };
    let ignores = |world: &mut World| {
        world.evm.ignored.insert(BUYER);
    };
    for (back, first) in [
        (200, 210),
        (250, 260),
        (255, 261),
        (260, 261),
        (268, 269),
        (269, 270),
    ] {
        assert_eq!(
            first_way_through_ethereum(back, ignores),
            Some(first),
            "back after {back} minutes"
        );
    }
    // If there are no blocks at all, waiting makes no sense.
    assert_eq!(
        first_way_through_ethereum(200, |world| world.evm.stopped = true),
        Some(200)
    );
    // And if everything works, that way is never used.
    assert_eq!(first_way_through_ethereum(200, |_| {}), None);
}

#[test]
fn the_sequencer_ignores_the_seller() {
    // The buyer works together with the sequencer, never confirms the payment, and waits for T2.
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 60 * HOUR, |age, world, buyer| {
        world.evm.ignored.insert(SELLER);
        if age == MINUTE {
            buyer.open(world);
        }
        if age >= 29 * HOUR {
            world.evm.ahead = HOUR as i64;
        }
        if age >= 31 * HOUR && buyer.state(world) == EscrowState::Open {
            buyer.call(world, Call::Refund); // works only from T2 on
        }
        buyer.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Swapped));
    assert_eq!(duel.change(), SWAPPED[1]);
}

#[test]
fn without_eth_on_ethereum_nobody_gives_away_a_secret() {
    // The same as before, but the seller cannot force anything in. The claim must not go out then, because the
    // sequencer would keep it and let the buyer take everything.
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 60 * HOUR, |age, world, buyer| {
        world.evm.without_ethereum.insert(SELLER);
        if age == MINUTE {
            buyer.open(world);
        }
        world.evm.stopped = (29 * HOUR..56 * HOUR).contains(&age);
        if age >= 56 * HOUR && buyer.state(world) == EscrowState::Open {
            buyer.call(world, Call::Refund);
        }
        buyer.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn a_clock_that_runs_behind_brings_no_claim() {
    // The sequencer works together with the buyer and dates its blocks a day back. So on Arbitrum it is still before
    // T1, when T1 has passed in the real world. If the seller sent the claim through Ethereum now, the buyer could
    // refund first and collect the OMB as well.
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 90 * HOUR, |age, world, buyer| {
        if age == MINUTE {
            buyer.open(world);
        }
        if age >= 10 * MINUTE {
            world.evm.ahead = -(24 * HOUR as i64);
            world.evm.ignored.insert(SELLER);
        }
        let claimed = world.evm.txs.iter().any(|tx| tx.call == Call::Claim);
        if buyer.state(world) == EscrowState::Open && (claimed || age == 53 * HOUR) {
            buyer.call(world, Call::Refund);
        }
        buyer.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

// ------------------------------------------------------------------------------ Blocks that are not final

#[test]
fn a_confirmation_that_can_be_undone_brings_no_claim() {
    // The sequencer shows the buyer's `ready`, waits for the claim, and then undoes both. With both halves of the key,
    // the buyer would get everything.
    let mut duel = Duel::new(Role::Buyer, ETH);
    let mut confirmed = false;
    duel.run(0, 60 * HOUR, |age, world, buyer| {
        if age == MINUTE {
            buyer.open(world);
        }
        if age == HOUR {
            world.evm.withholds = true;
            buyer.call(world, Call::Ready);
            confirmed = true;
        }
        let claimed = world.evm.txs.iter().any(|tx| tx.call == Call::Claim);
        if age == 5 * HOUR || (confirmed && claimed && age < 5 * HOUR) {
            world.evm.undo();
            buyer.call(world, Call::Refund);
            world.evm.withholds = false;
            confirmed = false;
        }
        buyer.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn a_t1_that_can_be_undone_brings_no_claim() {
    // The same with the clock: the sequencer shows a block after T1, and then goes back to a time before it.
    let mut duel = Duel::new(Role::Buyer, TOKEN);
    let mut undone = false;
    duel.run(0, 60 * HOUR, |age, world, buyer| {
        if age == MINUTE {
            buyer.open(world);
        }
        if age == 29 * HOUR + 30 * MINUTE {
            world.evm.withholds = true;
            world.evm.ahead = HOUR as i64;
        }
        let claimed = world.evm.txs.iter().any(|tx| tx.call == Call::Claim);
        if !undone && (claimed || age == 30 * HOUR - 2 * MINUTE) {
            undone = true;
            (world.evm.ahead, world.evm.withholds) = (0, false);
            world.evm.undo();
            buyer.call(world, Call::Refund);
        }
        buyer.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn a_t2_that_can_be_undone_brings_no_refund() {
    // The other way round: the buyer has confirmed the payment, and the seller waits until the refund shows `a`.
    let mut duel = Duel::new(Role::Seller, TOKEN);
    let mut undone = false;
    duel.run(0, 100 * HOUR, |age, world, seller| {
        if age == 20 * MINUTE {
            world.ombre.pay_now("seller", &seller.address, OMB);
        }
        if age == 55 * HOUR + 30 * MINUTE {
            world.evm.withholds = true;
            world.evm.ahead = HOUR as i64;
        }
        let refunded = world.evm.txs.iter().any(|tx| tx.call == Call::Refund);
        if !undone && (refunded || age == 56 * HOUR - 2 * MINUTE) {
            undone = true;
            (world.evm.ahead, world.evm.withholds) = (0, false);
            world.evm.undo();
            seller.call(world, Call::Claim);
        }
        seller.steal(world);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Swapped));
    assert_eq!(duel.change(), SWAPPED[0]);
}

#[test]
fn blocks_are_undone_at_any_time() {
    // An honest sequencer undoes what is not final, and does the same again a few minutes later.
    for start in 1..90 {
        let mut pair = Pair::new(ETH);
        let mut lost = Vec::new();
        pair.run(0, 60 * HOUR, |age, pair| {
            let evm = &mut pair.world.borrow_mut().evm;
            if age == start * MINUTE {
                lost = evm.undo();
                evm.stopped = true;
            }
            if age == (start + 5) * MINUTE {
                evm.stopped = false;
                lost.drain(..).for_each(|number| evm.send(number));
            }
            [true, true]
        });
        assert_eq!(
            pair.outcomes(),
            [Some(Outcome::Swapped); 2],
            "after {start} minutes"
        );
        assert_eq!(pair.changes(), SWAPPED);
    }
}

// ------------------------------------------------------------------------------------- Payments and fees

#[test]
fn a_paused_token_is_paid_out_later() {
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 80 * HOUR, |age, pair| {
        let paused = (40 * MINUTE..70 * HOUR).contains(&age);
        pair.world.borrow_mut().evm.paused = paused;
        if age == 60 * HOUR {
            // The claim is final, and the OMB have been collected. Only the payment is missing.
            assert_eq!(pair.outcomes(), [Some(Outcome::Swapped), None]);
            assert_eq!(pair.changes(), [SWAPPED[0], (0, SWAPPED[1].1)]);
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
    // The next try comes after 10 minutes, then after 20, 40, 80, and later every two hours. In that part of the test,
    // the program works only every ten minutes.
    let record = pair.seller.engine.as_ref().unwrap().swap(pair.ids[1]).unwrap();
    let payouts = record.transactions().iter().filter(|tx| tx.call == Call::Payout);
    let tries: Vec<u64> = payouts.map(|tx| tx.at / MINUTE).collect();
    let pauses: Vec<u64> = tries.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(pauses[..4], [10, 20, 40, 80]);
    assert!(
        pauses[4..].iter().all(|pause| (120..=130).contains(pause)),
        "{pauses:?}"
    );
    assert!((35..45).contains(&tries.len()), "{tries:?}");
}

#[test]
fn a_jump_of_the_fees_is_no_problem() {
    // The price rises a hundredfold, and only for some minutes.
    let mut pair = Pair::new(ETH);
    pair.run(0, 3 * HOUR, |age, pair| {
        let high = minutes(1, 100).contains(&age) && age % (20 * MINUTE) < 10 * MINUTE;
        pair.world.borrow_mut().evm.gas_price = if high { 2_000_000_000 } else { 20_000_000 };
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn a_transaction_with_too_low_a_fee_is_replaced_at_once() {
    // The seller has just signed the claim when Arbitrum stops. When it is back, everything costs ten times as much.
    for outage in [1, 70] {
        let mut pair = Pair::new(ETH);
        let mut back = None;
        pair.run(0, 4 * HOUR, |age, pair| {
            let mut world = pair.world.borrow_mut();
            let claiming = world.evm.txs.iter().any(|tx| tx.call == Call::Claim);
            if !claiming {
                world.evm.stopped = age >= 50 * MINUTE;
            } else if back.is_none() {
                back = Some(age - MINUTE + outage * MINUTE); // it was signed at the moment before this one
            }
            if back == Some(age) {
                world.evm.gas_price = 200_000_000;
                world.evm.stopped = false;
            }
            [true, true]
        });
        assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
        let record = pair.seller.engine.as_ref().unwrap().swap(pair.ids[1]).unwrap();
        let claims = record.transactions().iter().filter(|tx| tx.call == Call::Claim);
        let claims: Vec<_> = claims.map(|tx| (tx.at - START, tx.nonce, tx.max_fee)).collect();
        // They have the same nonce, so only one of them can ever run.
        let first = back.unwrap() - outage * MINUTE;
        assert_eq!(
            claims,
            [(first, 0, 100_000_000), (back.unwrap(), 0, 1_000_000_000)]
        );
    }
}

#[test]
fn a_transaction_never_costs_more_than_the_account_has() {
    // The buyer has 1 ETH and pays 0.9 of it. Arbitrum stops before the escrow opens, and when it is back, everything
    // costs much more. `open` may use 2.5 million gas here, so the buyer can pay 40 gwei for each unit.
    const GWEI: u128 = 1_000_000_000;
    let normal = GWEI / 50;
    for (price, fees, outcome) in [
        (20 * GWEI, vec![5 * normal, 40 * GWEI], Outcome::Swapped),
        (40 * GWEI, vec![5 * normal, 40 * GWEI], Outcome::Swapped),
        (41 * GWEI, vec![5 * normal], Outcome::NothingPaid),
    ] {
        let mut pair = Pair::with_trade(Trade {
            asset_amount: ONE_ETH / 10 * 9,
            ..trade(ETH)
        });
        pair.run(0, 3 * HOUR, |age, pair| {
            let mut world = pair.world.borrow_mut();
            world.evm.stopped = age < 5 * MINUTE;
            world.evm.gas_price = if minutes(5, 40).contains(&age) {
                price
            } else {
                normal
            };
            [true, true]
        });
        assert_eq!(pair.outcomes(), [Some(outcome); 2]);
        let record = pair.buyer.engine.as_ref().unwrap().swap(pair.ids[0]).unwrap();
        let openings = record.transactions().iter().filter(|tx| tx.call == Call::Open);
        assert_eq!(openings.map(|tx| tx.max_fee).collect::<Vec<_>>(), fees);
    }
}

#[test]
fn another_program_uses_the_same_account() {
    let mut pair = Pair::new(ETH);
    pair.run(0, 3 * HOUR, |_, pair| {
        // Every minute, before the engine can do something, somebody else makes a transaction.
        let mut world = pair.world.borrow_mut();
        for state in [BUYER, SELLER] {
            world.evm.latest.accounts.get_mut(&state).unwrap().nonce += 1;
            world.evm.fixed.accounts.get_mut(&state).unwrap().nonce += 1;
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

// ------------------------------------------------------------------------------------------------- Ombre

#[test]
fn slow_ombre_blocks_lead_to_a_refund_in_time() {
    let mut pair = Pair::new(ETH);
    pair.run(0, 12 * HOUR, |age, pair| {
        pair.world.borrow_mut().ombre.block_time = 15 * MINUTE;
        match pair.escrow_state() {
            EscrowState::Open => assert!(age <= 4 * HOUR + MINUTE),
            EscrowState::Refunded => assert!(age >= 4 * HOUR),
            state => assert!(age < MINUTE, "{state:?}"),
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Returned); 2]);
    assert_eq!(pair.changes(), NOTHING);
}

#[test]
fn an_undone_omb_payment_is_sent_again() {
    // Ombre loses 15 blocks, and with them the payment. That is fewer than the agreed confirmations.
    for start in 16..60 {
        let mut pair = Pair::new(TOKEN);
        pair.run(0, 4 * HOUR, |age, pair| {
            if age == start * MINUTE {
                pair.world.borrow_mut().ombre.undo(15);
            }
            [true, true]
        });
        assert_eq!(
            pair.outcomes(),
            [Some(Outcome::Swapped); 2],
            "after {start} minutes"
        );
        assert_eq!(pair.changes(), SWAPPED);
    }
}

#[test]
fn omb_that_were_spent_elsewhere() {
    // The payment is in the pool, and the user has spent the same coins with another program. That gets into a block.
    let mut pair = Pair::new(TOKEN);
    let mut spent = false;
    pair.run(0, 4 * HOUR, |age, pair| {
        let mut world = pair.world.borrow_mut();
        world.ombre.block_time = 5 * MINUTE;
        if !spent
            && world
                .ombre
                .txs
                .first()
                .is_some_and(|tx| tx.sent && tx.block.is_none())
        {
            world.ombre.spend_elsewhere(0);
            spent = true;
        }
        assert!(spent || age < HOUR);
        [true, true]
    });
    assert_eq!(
        pair.outcomes(),
        [Some(Outcome::Returned), Some(Outcome::NothingPaid)]
    );
    assert_eq!(pair.changes()[0], (0, 0));
}

#[test]
fn a_silent_ombre_node_leads_to_a_refund_in_time() {
    // The buyer cannot see whether the OMB have arrived.
    for start in [2, 18, 30] {
        let mut pair = Pair::new(TOKEN);
        pair.run(0, 12 * HOUR, |age, pair| {
            if age == start * MINUTE {
                pair.world.borrow_mut().ombre.silent.insert("buyer".into());
            }
            if pair.escrow_state() == EscrowState::Refunded {
                assert!(age >= 4 * HOUR);
            }
            [true, true]
        });
        assert_eq!(
            pair.outcomes(),
            [Some(Outcome::Returned); 2],
            "silent after {start} minutes"
        );
        assert_eq!(pair.changes(), NOTHING);
    }
}

#[test]
fn a_silent_ombre_node_does_not_stop_the_claim() {
    // Once the seller has seen the confirmations, the claim does not depend on the Ombre node any more.
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 4 * HOUR, |age, pair| {
        if age == 45 * MINUTE {
            pair.world.borrow_mut().ombre.silent.insert("seller".into());
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn a_silent_evm_node_does_not_keep_the_omb() {
    // With the seller's secret on the disk, the buyer needs only the Ombre node.
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 4 * HOUR, |_, pair| {
        let record = pair.buyer.engine.as_ref().unwrap().swap(pair.ids[0]).unwrap();
        if record.outcome().is_none() && pair.escrow_state() == EscrowState::Claimed {
            pair.world.borrow_mut().evm.silent.insert(BUYER);
        }
        [true, true]
    });
    // The claim came after the buyer had looked, so the buyer never saw it.
    assert_eq!(pair.outcomes()[1], Some(Outcome::Swapped));
    pair.world.borrow_mut().evm.silent.clear();
    pair.buyer.work();
    pair.world.borrow_mut().evm.silent.insert(BUYER);
    pair.run(4 * HOUR, 5 * HOUR, |_, _| [true, false]);
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

// ------------------------------------------------------------------------------------------ Several swaps

#[test]
fn the_wallet_makes_one_payment_after_the_other() {
    // Three swaps at the same time with one wallet that holds just enough, in two coins.
    let mut shop = Shop::new(3);
    shop.run(3 * HOUR, |age, world| {
        let payments = world.ombre.txs.iter().filter(|tx| tx.outputs.len() == 2);
        let waiting = payments.filter(|tx| tx.sent && tx.block.is_none());
        assert!(waiting.count() <= 1, "two payments at once after {age} seconds");
    });
    assert_eq!(shop.outcomes(), [[Outcome::Swapped; 2]; 3]);
    assert_eq!(shop.world.borrow().omb_change("seller"), -3 * i128::from(OMB));
}

#[test]
fn a_payment_that_can_never_arrive_does_not_stop_the_next_one() {
    // Two swaps with one wallet. The user has spent the coins of the first payment with another program.
    let mut shop = Shop::new(2);
    let mut spent = false;
    shop.run(3 * HOUR, |_, world| {
        if !spent && world.ombre.txs.first().is_some_and(|tx| tx.sent) {
            world.ombre.spend_elsewhere(0);
            spent = true;
        }
    });
    assert!(spent);
    let failed = [Outcome::Returned, Outcome::NothingPaid];
    assert_eq!(shop.outcomes(), [failed, [Outcome::Swapped; 2]]);
}

/// Several swaps at the same time: one seller with one wallet, and a buyer for each swap.
struct Shop {
    world: Shared,
    seller: Program,
    buyers: Vec<(Program, [SwapId; 2])>,
}

impl Shop {
    fn new(swaps: u8) -> Self {
        let world = World::new();
        let mut seller = Program::new(&world, Role::Seller);
        let mut buyers = Vec::new();
        for n in 1..=swaps {
            let mut buyer = Program::new(&world, Role::Buyer);
            (buyer.node.account, seller.node.account) = ([0xb0 + n; 20], [0x50 + n; 20]);
            for account in [buyer.node.account, seller.node.account] {
                world.borrow_mut().evm.fund(account, ONE_ETH, 0);
            }
            let ids = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
            buyers.push((buyer, ids));
        }
        Self {
            world,
            seller,
            buyers,
        }
    }

    fn run(&mut self, to: u64, mut each: impl FnMut(u64, &mut World)) {
        for age in times(0, to) {
            self.world.borrow_mut().advance(START + age);
            for (buyer, _) in &mut self.buyers {
                buyer.work();
            }
            // The engine asks for one account at a time.
            let engine = self.seller.engine.as_ref().unwrap();
            let account_of = |id| engine.swap(id).unwrap().deal().seller;
            let swaps: Vec<_> = engine
                .unfinished()
                .into_iter()
                .map(|id| (id, account_of(id)))
                .collect();
            for (id, account) in swaps {
                self.seller.node.account = account;
                while self.seller.with(|e, c| e.step(id, c)).unwrap() == Step::Moved {}
            }
            each(age, &mut self.world.borrow_mut());
        }
    }

    /// The buyer's and the seller's outcome of each swap.
    fn outcomes(&self) -> Vec<[Outcome; 2]> {
        let outcomes = self.buyers.iter().map(|(buyer, [seller_id, buyer_id])| {
            [buyer.outcome(*buyer_id), self.seller.outcome(*seller_id)].map(Option::unwrap)
        });
        outcomes.collect()
    }
}

// ------------------------------------------------------------------------------------- A node that tells lies

/// A node whose answers are changed on the way.
struct Liar<'a>(Node, &'a dyn Fn(&mut EvmView));

impl Evm for Liar<'_> {
    fn look(&mut self, place: &Place<'_>) -> Result<EvmView, NoAnswer> {
        let mut view = self.0.look(place)?;
        self.1(&mut view);
        Ok(view)
    }
    fn sign(&mut self, order: &Order<'_>) -> Result<Signed, NoAnswer> {
        self.0.sign(order)
    }
    fn send(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.0.send(raw)
    }
    fn send_through_ethereum(&mut self, raw: &[u8]) -> Result<(), NoAnswer> {
        self.0.send_through_ethereum(raw)
    }
}

/// One step of a program whose node lies.
fn step_with_lie(program: &mut Program, id: SwapId, lie: &dyn Fn(&mut EvmView)) -> Result<Step, EngineError> {
    let (mut evm, mut ombre, clock) = (
        Liar(program.node.clone(), lie),
        program.node.clone(),
        program.clock(),
    );
    let mut chains = Chains {
        evm: &mut evm,
        ombre: &mut ombre,
        clock,
    };
    program.engine.as_mut().unwrap().step(id, &mut chains)
}

#[test]
fn answers_that_do_not_fit_together_stop_everything() {
    // The seller has paid, and `ready` is there, but not final yet. A lie could bring the claim out now.
    let mut pair = Pair::new(ETH);
    pair.run(0, 45 * MINUTE, |_, _| [true, true]);
    assert_eq!(pair.escrow_state(), EscrowState::Ready);
    assert_eq!(pair.seller.waits_for(), Waiting::Final);
    let id = pair.ids[1];
    let lies: [&dyn Fn(&mut EvmView); 10] = [
        &|view| view.chain_id = 1,
        &|view| view.latest.turn = Some(Role::Buyer),
        &|view| view.latest.turn = None,
        &|view| view.fixed.turn = Some(Role::Seller),
        &|view| view.fixed.time = view.latest.time + 1,
        &|view| view.latest.time = view.latest.opened_at - 1,
        &|view| view.latest.opened_at = 0,
        // What is final cannot be undone.
        &|view| (view.latest, view.fixed.state) = (view.fixed.clone(), EscrowState::Ready),
        &|view| view.fixed.state = EscrowState::Claimed,
        &|view| view.fixed.state = EscrowState::Refunded,
    ];
    for (number, lie) in lies.into_iter().enumerate() {
        let result = step_with_lie(&mut pair.seller, id, lie);
        assert!(
            matches!(result, Err(EngineError::Contradiction(_))),
            "lie {number}: {result:?}"
        );
    }
    assert_eq!(signed(&pair.seller, id, Call::Claim), 0);

    // A secret that belongs to somebody else is no secret of this swap, and a word that is none is no secret at all.
    let stranger = *swap_keys::SpendShare::generate().unwrap().to_evm_word();
    let claimed = |secret| {
        move |view: &mut EvmView| {
            let latest = &mut view.latest;
            (latest.state, latest.turn, latest.secret) = (EscrowState::Claimed, None, Some(secret));
        }
    };
    let result = step_with_lie(&mut pair.buyer, pair.ids[0], &claimed(stranger));
    assert_eq!(
        result,
        Err(EngineError::Contradiction("a published secret that does not fit"))
    );
    let result = step_with_lie(&mut pair.buyer, pair.ids[0], &claimed([0xff; 32]));
    assert_eq!(result, Ok(Step::Waiting(Waiting::EvmNode)));

    // Without the lies, the swap goes on as if nothing had happened.
    pair.run(45 * MINUTE, 2 * HOUR, |_, _| [true, true]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn an_escrow_that_the_factory_did_not_announce_gets_no_omb() {
    let mut pair = Pair::new(ETH);
    pair.run(0, 14 * MINUTE, |_, _| [true, true]);
    pair.world.borrow_mut().advance(START + 20 * MINUTE);
    let id = pair.ids[1];
    let lies: [&dyn Fn(&mut EvmView); 7] = [
        &|view| view.fixed.opening = None,
        &|view| view.latest.opening = None,
        &|view| view.fixed.opening.as_mut().unwrap().0[0] ^= 1,
        &|view| view.fixed.opening.as_mut().unwrap().1.amount -= 1,
        &|view| view.fixed.opening.as_mut().unwrap().1.seller = BUYER,
        &|view| view.fixed.balance -= 1,
        &|view| view.latest.balance -= 1,
    ];
    for (number, lie) in lies.into_iter().enumerate() {
        assert_eq!(
            step_with_lie(&mut pair.seller, id, lie),
            Ok(Step::Waiting(Waiting::Final)),
            "lie {number}"
        );
    }
    let stopped = step_with_lie(&mut pair.seller, id, &|view| view.alive = false);
    assert_eq!(stopped, Ok(Step::Waiting(Waiting::Chain)));
    let poor = step_with_lie(&mut pair.seller, id, &|view| view.eth = 1);
    assert_eq!(
        poor,
        Ok(Step::Waiting(Waiting::Fees)),
        "without the fees for the claim, the seller does not pay"
    );
    assert!(pair.world.borrow().ombre.txs.is_empty());
    assert_eq!(step_with_lie(&mut pair.seller, id, &|_| {}), Ok(Step::Moved));
}

#[test]
fn absurd_numbers_do_no_harm() {
    let lies: [&dyn Fn(&mut EvmView); 6] = [
        &|view| view.gas_price = u128::MAX,
        &|view| view.data_gas = u64::MAX,
        &|view| (view.gas_price, view.data_gas) = (u128::MAX, u64::MAX),
        &|view| (view.eth, view.asset, view.allowance) = (0, 0, 0),
        &|view| (view.eth, view.asset, view.allowance) = (u128::MAX, u128::MAX, u128::MAX),
        &|view| (view.nonce, view.ethereum) = (u64::MAX, Some(u64::MAX)),
    ];
    for (number, lie) in lies.into_iter().enumerate() {
        for minutes in [0, 16, 42, 60] {
            let mut pair = Pair::new(TOKEN);
            pair.run(0, minutes * MINUTE, |age, _| [age > 0, age > 0]);
            for _ in 0..5 {
                // It may refuse or wait. It must not panic.
                let _ = step_with_lie(&mut pair.buyer, pair.ids[0], lie);
                let _ = step_with_lie(&mut pair.seller, pair.ids[1], lie);
            }
            let secrets = pair
                .world
                .borrow()
                .evm
                .txs
                .iter()
                .filter(|tx| tx.secret.is_some())
                .count();
            assert!(
                secrets == 0 || minutes == 60,
                "lie {number} after {minutes} minutes"
            );
        }
    }
}
