// SPDX-License-Identifier: BSD-3-Clause
//! Whole swaps: when everything goes well, and every row of the table in section 8 of docs/protocol.md.

mod sim;
use sim::evm::TOKEN;
use sim::*;
use swap_engine::*;
use swap_keys::Role;

const MINUTE: u64 = 60;

#[test]
fn a_swap_with_eth_and_with_a_token() {
    for asset in [ETH, TOKEN] {
        let mut pair = Pair::new(asset);
        let mut done = None;
        pair.run(0, 4 * HOUR, |age, pair| {
            if done.is_none() && pair.outcomes() == [Some(Outcome::Swapped); 2] {
                done = Some(age);
            }
            [true, true]
        });
        assert_eq!(pair.changes(), SWAPPED);
        assert!(
            done.is_some_and(|age| age < 80 * MINUTE),
            "done after {done:?} seconds"
        );
        // USDT on Ethereum changes an allowance only from or to 0. Here it was 0 already.
        let calls = |program: &Program, id| -> Vec<Call> {
            program
                .engine
                .as_ref()
                .unwrap()
                .swap(id)
                .unwrap()
                .transactions()
                .iter()
                .map(|tx| tx.call)
                .collect()
        };
        let approve = if asset == ETH {
            vec![]
        } else {
            vec![Call::Approve(PRICE)]
        };
        assert_eq!(
            calls(&pair.buyer, pair.ids[0]),
            [approve, vec![Call::Open, Call::Ready]].concat()
        );
        assert_eq!(calls(&pair.seller, pair.ids[1]), [Call::Claim]);
    }
}

#[test]
fn either_side_can_make_the_offer() {
    let world = World::new();
    let mut buyer = Program::new(&world, Role::Buyer);
    let mut seller = Program::new(&world, Role::Seller);
    let [buyer_id, seller_id] = talk(&mut buyer, &mut seller, Role::Seller, trade(ETH));
    let mut pair = Pair {
        world,
        buyer,
        seller,
        asset: ETH,
        ids: [buyer_id, seller_id],
    };
    pair.run(0, 2 * HOUR, |_, _| [true, true]);
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn an_old_allowance_is_reset_first() {
    let mut pair = Pair::new(TOKEN);
    pair.world
        .borrow_mut()
        .evm
        .latest
        .accounts
        .get_mut(&BUYER)
        .unwrap()
        .allowance = 5;
    pair.run(0, 2 * HOUR, |_, _| [true, true]);
    assert_eq!(pair.changes(), SWAPPED);
    let record = pair.buyer.engine.as_ref().unwrap().swap(pair.ids[0]).unwrap();
    let calls: Vec<Call> = record.transactions().iter().map(|tx| tx.call).collect();
    assert_eq!(
        calls,
        [Call::Approve(0), Call::Approve(PRICE), Call::Open, Call::Ready]
    );
}

#[test]
fn the_least_money_that_is_enough_to_begin_is_enough_to_the_end() {
    for asset in [ETH, TOKEN] {
        let world = World::new();
        for (role, account) in [(Role::Buyer, BUYER), (Role::Seller, SELLER)] {
            let payment = if role == Role::Buyer { PRICE } else { 0 };
            let (eth, tokens) = if asset == ETH { (payment, 0) } else { (0, payment) };
            let mut world = world.borrow_mut();
            world.evm.fund(account, least_fees(role, asset) + eth, tokens);
            world.evm.latest.accounts.get_mut(&account).unwrap().allowance = 5;
        }
        let mut buyer = Program::new(&world, Role::Buyer);
        let mut seller = Program::new(&world, Role::Seller);
        let [seller_id, buyer_id] = talk(&mut seller, &mut buyer, Role::Buyer, trade(asset));
        let mut pair = Pair {
            world,
            buyer,
            seller,
            asset,
            ids: [buyer_id, seller_id],
        };
        pair.run(0, 2 * HOUR, |_, _| [true, true]);
        assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    }
}

#[test]
fn larger_swaps_with_more_confirmations() {
    for (confirmations, longest) in [(60, 2 * HOUR), (120, 3 * HOUR)] {
        let mut pair = Pair::with_trade(Trade {
            confirmations,
            ..trade(ETH)
        });
        pair.run(0, longest, |age, pair| {
            // The buyer does not confirm one block too early.
            if pair.escrow_state() == EscrowState::Open && age > 20 * MINUTE {
                let block = pair.payment().unwrap().block;
                assert!(
                    block.is_none_or(|block| block.blocks_after <= confirmations),
                    "{block:?}"
                );
            }
            [true, true]
        });
        assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
        assert_eq!(pair.changes(), SWAPPED);
    }
}

// ---------------------------------------------------------------------------------- The table in section 8

#[test]
fn no_omb_arrive() {
    let mut duel = Duel::new(Role::Seller, ETH);
    duel.run(0, 3 * HOUR, |age, world, seller| {
        // The buyer waits 100 minutes and not longer.
        match seller.state(world) {
            EscrowState::Open => assert!(age <= 101 * MINUTE),
            EscrowState::Refunded => assert!(age > 100 * MINUTE),
            _ => assert!(age < MINUTE),
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn the_wrong_omb_arrive() {
    // Something is wrong with each of these payments: the amount, the lock, the origin, or the number of outputs.
    for case in 0..6 {
        let mut duel = Duel::new(Role::Seller, TOKEN);
        duel.run(0, 3 * HOUR, |age, world, seller| {
            if age == 20 * MINUTE {
                let amounts: &[u64] = match case {
                    0 => &[OMB - 1],
                    1 => &[OMB + 1],
                    2 => &[OMB / 2, OMB / 2],
                    _ => &[OMB],
                };
                for amount in amounts {
                    let tx = world.ombre.pay_now("seller", &seller.address, *amount);
                    let output = world.ombre.txs[tx].outputs[0];
                    match case {
                        3 => world.ombre.coins[output].unlock_time = 1,
                        4 => world.ombre.coins[output].unlock_time = u64::MAX,
                        5 => world.ombre.coins[output].coinbase = true,
                        _ => {}
                    }
                }
            }
            assert_ne!(seller.state(world), EscrowState::Ready, "case {case}");
            true
        });
        assert_eq!(duel.outcome(), Some(Outcome::Returned), "case {case}");
        assert_eq!(duel.change(), (0, 0));
    }
}

#[test]
fn the_buyer_refunds_after_the_omb_arrived() {
    // At once, when the payment is confirmed, after the time for decisions, and just before T1
    for minutes in [30, 60, 300, 30 * 60 - 1] {
        let mut duel = Duel::new(Role::Buyer, TOKEN);
        duel.run(0, 40 * HOUR, |age, world, buyer| {
            match age / MINUTE {
                1 => buyer.open(world),
                now if now == minutes => buyer.call(world, Call::Refund),
                _ => {}
            }
            true
        });
        assert_eq!(duel.outcome(), Some(Outcome::Returned), "after {minutes} minutes");
        assert_eq!(duel.change(), (0, 0));
    }
}

#[test]
fn the_buyer_disappears_after_the_omb_arrived() {
    let mut pair = Pair::new(ETH);
    // The buyer opens the escrow and is gone until two days after T2.
    pair.run(0, 110 * HOUR, |age, pair| {
        if pair.escrow_state() == EscrowState::Claimed {
            assert!((30 * HOUR..31 * HOUR).contains(&age) || pair.outcomes()[1].is_some());
        }
        [!(10 * MINUTE..104 * HOUR).contains(&age), true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn the_seller_misses_the_last_moment() {
    // The seller is gone after the payment, and comes back a little after the last moment for a claim: hour 48.
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 60 * HOUR, |age, pair| {
        assert_ne!(pair.escrow_state(), EscrowState::Claimed);
        if (49 * HOUR..56 * HOUR).contains(&age) {
            assert_eq!(pair.seller.waits_for(), Waiting::Refund);
        }
        [true, !(25 * MINUTE..48 * HOUR + 2 * MINUTE).contains(&age)]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Returned); 2]);
    assert_eq!(pair.changes(), NOTHING);
}

#[test]
fn the_seller_comes_back_just_in_time() {
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 60 * HOUR, |age, _| {
        [true, !(25 * MINUTE..48 * HOUR - 2 * MINUTE).contains(&age)]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn the_buyer_is_offline_until_t1_and_the_seller_is_dishonest() {
    // This is the one case in which somebody loses a payment. The buyer who comes back before T1 loses nothing.
    for (back, expected) in [
        (30 * HOUR - 5 * MINUTE, Outcome::Returned),
        (30 * HOUR + 5 * MINUTE, Outcome::Lost),
    ] {
        let mut duel = Duel::new(Role::Seller, ETH);
        duel.run(0, 90 * HOUR, |age, world, seller| {
            if age >= 30 * HOUR && seller.state(world) == EscrowState::Open {
                seller.call(world, Call::Claim);
            }
            !(5 * MINUTE..back).contains(&age)
        });
        assert_eq!(duel.outcome(), Some(expected));
        let paid = if expected == Outcome::Lost {
            -(PRICE as i128)
        } else {
            0
        };
        assert_eq!(duel.change(), (paid, 0));
    }
}

#[test]
fn a_dishonest_seller_leaves_something_else_behind() {
    // The buyer stays away until T1 and loses the payment. What is at the joint address goes to the buyer, although it
    // is too little. And if nobody can spend it for years, the swap comes to an end all the same.
    for (amount, unlock_time, collected) in [(OMB / 2, 0, OMB / 2), (1, u64::MAX, 0)] {
        let mut duel = Duel::new(Role::Seller, ETH);
        duel.run(0, 90 * HOUR, |age, world, seller| {
            if age == 20 * MINUTE {
                let tx = world.ombre.pay_now("seller", &seller.address, amount);
                let output = world.ombre.txs[tx].outputs[0];
                world.ombre.coins[output].unlock_time = unlock_time;
            }
            if age >= 30 * HOUR && seller.state(world) == EscrowState::Open {
                seller.call(world, Call::Claim);
            }
            !(5 * MINUTE..31 * HOUR).contains(&age)
        });
        assert_eq!(duel.outcome(), Some(Outcome::Lost));
        assert_eq!(duel.change(), (-(PRICE as i128), collected.into()));
    }
}

// ------------------------------------------------------------------------------------------ Other people

#[test]
fn the_seller_never_claims() {
    let mut duel = Duel::new(Role::Seller, TOKEN);
    duel.run(0, 60 * HOUR, |age, world, seller| {
        if age == 20 * MINUTE {
            world.ombre.pay_now("seller", &seller.address, OMB);
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::Returned));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn a_buyer_who_confirms_too_early_loses_nothing() {
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 40 * HOUR, |age, world, buyer| {
        match age / MINUTE {
            1 => buyer.open(world),
            2 => buyer.call(world, Call::Ready),
            _ => {}
        }
        true
    });
    // The seller has not paid, and has not taken what the buyer gave away by mistake.
    assert_eq!(duel.outcome(), Some(Outcome::NothingPaid));
    assert_eq!(duel.change(), (0, 0));
    assert_eq!(duel.cheater.state(&duel.world.borrow()), EscrowState::Ready);
}

#[test]
fn a_buyer_who_never_opens_the_escrow() {
    let mut duel = Duel::new(Role::Buyer, ETH);
    let mut over = None;
    duel.run(0, 2 * HOUR, |age, _, _| {
        over = Some(age);
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::NothingPaid));
    // The same account can be used again at once.
    let account = duel.honest.node.account;
    duel.honest
        .with(|e, c| e.offer(Role::Seller, account, trade(ETH), c))
        .map(drop)
        .unwrap();
}

#[test]
fn a_buyer_who_opens_the_escrow_too_late() {
    // The offer was good for 30 minutes. The contract would allow more, because this buyer has asked it to.
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 2 * HOUR, |age, world, buyer| {
        if age == 31 * MINUTE {
            buyer.open(world);
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::NothingPaid));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn somebody_sends_something_to_the_escrow() {
    let mut pair = Pair::new(TOKEN);
    pair.run(0, 2 * HOUR, |_, pair| {
        let world = &mut *pair.world.borrow_mut();
        for state in [&mut world.evm.latest, &mut world.evm.fixed] {
            if let Some(escrow) = state.escrows.values_mut().find(|e| e.state == EscrowState::Open) {
                escrow.balance = PRICE + 1;
            }
        }
        [true, true]
    });
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    let more = (PRICE as i128 + 1, -i128::from(OMB));
    assert_eq!(
        pair.changes(),
        [SWAPPED[0], more],
        "the payment and the gift go to the seller"
    );
}

#[test]
fn an_escrow_that_holds_too_little_gets_no_omb() {
    let mut duel = Duel::new(Role::Buyer, TOKEN);
    duel.run(0, 3 * HOUR, |age, world, buyer| {
        if age == MINUTE {
            buyer.open(world);
            world
                .evm
                .latest
                .escrows
                .values_mut()
                .for_each(|escrow| escrow.balance = PRICE - 1);
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::NothingPaid));
    assert_eq!(duel.change(), (0, 0));
}

#[test]
fn an_opening_that_can_be_undone_gets_no_omb() {
    // A dishonest sequencer shows the opening, but never writes it to Ethereum.
    let mut duel = Duel::new(Role::Buyer, ETH);
    duel.run(0, 3 * HOUR, |age, world, buyer| {
        world.evm.withholds = true;
        if age == MINUTE {
            buyer.open(world);
        }
        if age == 2 * HOUR {
            world.evm.undo();
        }
        true
    });
    assert_eq!(duel.outcome(), Some(Outcome::NothingPaid));
    assert_eq!(duel.change(), (0, 0));
}
