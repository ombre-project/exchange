// SPDX-License-Identifier: BSD-3-Clause
//! What the user does with the accounts apart from the swaps: sending ETH and tokens away, and the like.

mod sim;
use sim::evm::TOKEN;
use sim::*;
use swap_engine::*;
use swap_keys::{EvmAddress, Role};

const MINUTE: u64 = 60;
const HOME: EvmAddress = [0x0e; 20];

/// One program without any swap.
fn alone() -> (Shared, Program) {
    let world = World::new();
    let program = Program::new(&world, Role::Buyer);
    (world, program)
}

fn errand(task: Task) -> Errand {
    Errand {
        account: BUYER,
        on_ethereum: false,
        task,
    }
}

fn eth(amount: Option<u128>) -> Task {
    Task::SendEth { to: HOME, amount }
}

fn begin(program: &mut Program, errand: &Errand) -> Result<SwapId, EngineError> {
    program.with(|engine, chains| engine.begin_errand(errand.clone(), chains))
}

/// Lets time pass, minute by minute.
fn run(world: &Shared, program: &mut Program, minutes: std::ops::Range<u64>) {
    for minute in minutes {
        world.borrow_mut().advance(START + minute * MINUTE);
        program.work();
    }
}

fn worked(program: &Program, id: SwapId) -> Option<bool> {
    program.engine.as_ref().unwrap().errand(id).unwrap().worked()
}

/// What an account has on the chain of the swaps: ETH and tokens.
fn has(world: &Shared, account: EvmAddress) -> (u128, u128) {
    let accounts = &world.borrow().evm.latest.accounts;
    let account = accounts.get(&account).cloned().unwrap_or_default();
    (account.eth, account.token)
}

#[test]
fn eth_and_tokens_go_where_the_user_wants() {
    let (world, mut program) = alone();
    let token = |amount| Task::SendToken {
        token: TOKEN,
        to: HOME,
        amount,
    };
    let mint = Task::Mint {
        token: TOKEN,
        amount: 5,
    };
    let create = Task::Create { code: vec![1, 2, 3] };
    let mut minute = 0;
    for (task, expected) in [
        (eth(Some(7)), (7, 0)),
        (token(PRICE), (7, PRICE)),
        (mint, (7, PRICE)),
        (create, (7, PRICE)),
    ] {
        let id = begin(&mut program, &errand(task.clone())).unwrap();
        assert_eq!(program.engine.as_ref().unwrap().unfinished(), [id]);
        run(&world, &mut program, minute..minute + 1);
        assert_eq!(has(&world, HOME), expected, "{task:?}");
        assert_eq!(
            program.last,
            [(id, Step::Waiting(Waiting::Transaction(Call::Errand)))]
        );
        run(&world, &mut program, minute + 1..minute + 14);
        assert_eq!(program.last, [(id, Step::Waiting(Waiting::Final))]);
        assert_eq!(worked(&program, id), None);
        run(&world, &mut program, minute + 14..minute + 20);
        assert_eq!(worked(&program, id), Some(true));
        minute += 20;
    }
    assert_eq!(has(&world, BUYER).1, 9 * PRICE + 5);
    // Everything that is left, except for the part of the highest fee that nobody took.
    let id = begin(&mut program, &errand(eth(None))).unwrap();
    run(&world, &mut program, minute..minute + 20);
    assert_eq!(worked(&program, id), Some(true));
    let ((left, _), (home, _)) = (has(&world, BUYER), has(&world, HOME));
    let fee = 400_000 * 20_000_000 * 5;
    assert!(left < fee && left > 0, "{left}");
    assert_eq!(
        world.borrow().evm.latest.accounts[&BUYER].fees + left + home,
        ONE_ETH
    );
    let record = program.engine.as_ref().unwrap().errand(id).unwrap();
    assert_eq!(
        (record.errand(), record.transactions().len()),
        (&errand(eth(None)), 1)
    );
    // Now there is nothing left that it could send. An errand without a transaction can be cancelled.
    let id = begin(&mut program, &errand(eth(None))).unwrap();
    run(&world, &mut program, minute + 20..minute + 40);
    assert_eq!(program.last, [(id, Step::Waiting(Waiting::Fees))]);
    let mut cancel = |id| program.with(|engine, chains| engine.cancel(id, chains.clock));
    assert_eq!(cancel(id), Ok(()));
    assert_eq!(cancel(id), Err(EngineError::TooLate));
    program.copy();
    program.restart();
    assert_eq!(worked(&program, id), Some(false));
    assert_eq!(program.engine.as_ref().unwrap().unfinished(), []);
}

#[test]
fn an_errand_with_a_transaction_cannot_be_cancelled() {
    let (world, mut program) = alone();
    let id = begin(&mut program, &errand(eth(Some(7)))).unwrap();
    // The first step signs the transaction. Now it could be anywhere.
    program.with(|engine, chains| engine.step(id, chains)).unwrap();
    program.copy();
    let cancel = |program: &mut Program| program.with(|engine, chains| engine.cancel(id, chains.clock));
    assert_eq!(cancel(&mut program), Err(EngineError::TooLate));
    run(&world, &mut program, 0..20);
    assert_eq!(worked(&program, id), Some(true));
    assert_eq!(cancel(&mut program), Err(EngineError::TooLate));
}

#[test]
fn eth_on_ethereum_can_be_sent_too() {
    let (world, mut program) = alone();
    let payer = payer("buyer");
    let errand = |amount| Errand {
        account: payer,
        on_ethereum: true,
        task: eth(amount),
    };
    let first = begin(&mut program, &errand(Some(ONE_ETH / 100))).unwrap();
    assert_eq!(begin(&mut program, &errand(None)), Err(EngineError::AccountInUse));
    run(&world, &mut program, 0..13);
    assert_eq!(worked(&program, first), None, "it is not final yet");
    run(&world, &mut program, 13..15);
    assert_eq!(worked(&program, first), Some(true));
    let before = world.borrow().evm.payers[&payer].eth;
    assert!(before < ONE_ETH / 100 * 9);
    let second = begin(&mut program, &errand(None)).unwrap();
    run(&world, &mut program, 15..30);
    assert_eq!(worked(&program, second), Some(true));
    assert!(world.borrow().evm.payers[&payer].eth < 400_000 * 5_000_000_000);
}

#[test]
fn a_kill_at_every_moment_sends_nothing_twice() {
    for on_ethereum in [false, true] {
        let mut moments = 0;
        for kill in 0.. {
            let (world, mut program) = alone();
            let account = if on_ethereum { payer("buyer") } else { BUYER };
            let errand = Errand {
                account,
                on_ethereum,
                task: eth(Some(ONE_ETH / 100)),
            };
            let id = begin(&mut program, &errand).unwrap();
            program.restart();
            program.node.killer.left.set(Some(kill));
            program.node.killer.calls.set(0);
            run(&world, &mut program, 0..40);
            assert_eq!(worked(&program, id), Some(true), "killed at moment {kill}");
            let nonce = if on_ethereum {
                world.borrow().evm.payers[&account].nonce
            } else {
                assert_eq!(has(&world, HOME).0, ONE_ETH / 100, "killed at moment {kill}");
                world.borrow().evm.latest.accounts[&account].nonce
            };
            assert_eq!(nonce, 1, "killed at moment {kill}");
            if program.killed == 0 {
                moments = program.node.killer.calls.get();
                break;
            }
        }
        assert!(moments > 30, "{moments}");
    }
}

#[test]
fn a_fee_that_is_too_low_is_raised() {
    // The price rises before the transaction is in a block. The new one takes the place of the old one, so only one of
    // them can ever run.
    for on_ethereum in [false, true] {
        let (world, mut program) = alone();
        let account = if on_ethereum { payer("buyer") } else { BUYER };
        let errand = Errand {
            account,
            on_ethereum,
            task: eth(Some(1)),
        };
        let id = begin(&mut program, &errand).unwrap();
        {
            let evm = &mut world.borrow_mut().evm;
            evm.ignored.insert(BUYER);
            evm.ethereum_full = true;
        }
        run(&world, &mut program, 0..3);
        {
            let evm = &mut world.borrow_mut().evm;
            // Just more than the five times that the first one allows.
            (evm.gas_price, evm.ethereum_price) = (evm.gas_price * 5 + 1, evm.ethereum_price * 5 + 1);
        }
        run(&world, &mut program, 3..5);
        {
            let evm = &mut world.borrow_mut().evm;
            evm.ignored.clear();
            evm.ethereum_full = false;
        }
        run(&world, &mut program, 5..30);
        assert_eq!(worked(&program, id), Some(true));
        let record = program.engine.as_ref().unwrap().errand(id).unwrap();
        let fees: Vec<_> = record
            .transactions()
            .iter()
            .map(|tx| (tx.nonce, tx.max_fee))
            .collect();
        let price = if on_ethereum { 1_000_000_000 } else { 20_000_000 };
        assert_eq!(fees, [(0, 5 * price), (0, 5 * (5 * price + 1))]);
    }
}

#[test]
fn a_raised_fee_is_an_eighth_more_at_least() {
    // The account has too little for five times the price, so the first one offers all it can. Then the price is a bit
    // higher than that. A chain takes the place of a transaction only for an eighth more.
    let token = Task::SendToken {
        token: TOKEN,
        to: HOME,
        amount: 1,
    };
    for (task, sent) in [(eth(Some(1)), 1), (token, 0)] {
        let (world, mut program) = alone();
        let rich = |world: &Shared, eth| {
            let accounts = &mut world.borrow_mut().evm.latest.accounts;
            accounts.get_mut(&BUYER).unwrap().eth = eth + sent;
        };
        let price = 20_000_000;
        rich(&world, 400_000 * 2 * price);
        let id = begin(&mut program, &errand(task)).unwrap();
        world.borrow_mut().evm.ignored.insert(BUYER);
        run(&world, &mut program, 0..2);
        world.borrow_mut().evm.gas_price = 2 * price + 1;
        rich(&world, 400_000 * (2 * price + price / 4));
        run(&world, &mut program, 2..4);
        assert_eq!(program.last, [(id, Step::Waiting(Waiting::Fees))]);
        rich(&world, 400_000 * (2 * price + price / 4 + 1));
        run(&world, &mut program, 4..5);
        let record = program.engine.as_ref().unwrap().errand(id).unwrap();
        let fees: Vec<_> = record.transactions().iter().map(|tx| tx.max_fee).collect();
        assert_eq!(fees, [2 * price, 2 * price + price / 4 + 1]);
    }
}

#[test]
fn an_errand_that_was_undone_goes_out_again() {
    let (world, mut program) = alone();
    let id = begin(&mut program, &errand(eth(Some(9)))).unwrap();
    run(&world, &mut program, 0..5);
    assert_eq!(has(&world, HOME).0, 9);
    world.borrow_mut().evm.undo();
    assert_eq!(has(&world, HOME).0, 0);
    run(&world, &mut program, 5..30);
    assert_eq!((has(&world, HOME).0, worked(&program, id)), (9, Some(true)));
    let engine = program.engine.as_ref().unwrap();
    assert_eq!(engine.errand(id).unwrap().transactions().len(), 1);
}

#[test]
fn an_errand_that_fails_is_over_too() {
    let (world, mut program) = alone();
    for state in ["latest", "fixed"] {
        let evm = &mut world.borrow_mut().evm;
        let state = if state == "latest" {
            &mut evm.latest
        } else {
            &mut evm.fixed
        };
        state.accounts.get_mut(&BUYER).unwrap().frozen = true;
    }
    let task = Task::SendToken {
        token: TOKEN,
        to: HOME,
        amount: 1,
    };
    let id = begin(&mut program, &errand(task)).unwrap();
    run(&world, &mut program, 0..30);
    assert_eq!(worked(&program, id), Some(false));
    let step = program.with(|engine, chains| engine.step(id, chains));
    assert_eq!(step, Ok(Step::ErrandDone { worked: false }));
    // What cannot work is refused at once, and nothing is written down.
    let nothing = errand(Task::Create { code: Vec::new() });
    let error = begin(&mut program, &nothing).unwrap_err();
    assert_eq!(
        error,
        EngineError::NoAnswer(NoAnswer("this would create nothing".into()))
    );
    assert_eq!(program.engine.as_ref().unwrap().all(), [id]);
}

#[test]
fn an_errand_and_a_swap_never_share_an_account() {
    let world = World::new();
    let (mut buyer, mut seller) = (
        Program::new(&world, Role::Buyer),
        Program::new(&world, Role::Seller),
    );
    let trade = trade(ETH);
    let offer = |program: &mut Program, trade: &Trade| {
        let offer = program.with(|e, c| e.offer(Role::Buyer, BUYER, trade.clone(), c));
        offer.err().map(|refusal| refusal.to_string())
    };
    let on_ethereum = Errand {
        account: payer("buyer"),
        on_ethereum: true,
        task: eth(Some(1)),
    };
    let used = Some("something that is not finished uses the account".to_owned());
    let mut minute = 0;
    for errand in [errand(eth(Some(1))), on_ethereum.clone()] {
        assert_eq!(offer(&mut buyer, &trade), None);
        begin(&mut buyer, &errand).unwrap();
        assert_eq!(offer(&mut buyer, &trade), used);
        run(&world, &mut buyer, minute..minute + 30);
        minute += 30;
    }
    let [_, id] = talk(&mut seller, &mut buyer, Role::Buyer, trade.clone());
    assert_eq!(id, SwapId(3), "swaps and errands have different numbers");
    assert_eq!(
        begin(&mut buyer, &errand(eth(Some(1)))),
        Err(EngineError::AccountInUse)
    );
    assert_eq!(begin(&mut buyer, &on_ethereum), Err(EngineError::AccountInUse));
    // Another account on the chain of the swaps is free.
    world.borrow_mut().evm.fund(HOME, ONE_ETH, 0);
    let other = Errand {
        account: HOME,
        ..errand(eth(Some(1)))
    };
    assert_eq!(begin(&mut buyer, &other), Ok(SwapId(4)));
    buyer.restart();
    let engine = buyer.engine.as_ref().unwrap();
    assert_eq!(
        (engine.all().len(), engine.unfinished()),
        (4, vec![SwapId(3), SwapId(4)])
    );
    assert!(engine.uses(&HOME) && engine.uses(&BUYER) && !engine.uses(&SELLER));
}
