// SPDX-License-Identifier: BSD-3-Clause
//! The talk before a swap: nobody can disturb it, and nothing that the other side proposes gets past the limits.

mod sim;
use sim::evm::TOKEN;
use sim::ombre::Signers;
use sim::*;
use swap_engine::message::*;
use swap_engine::*;
use swap_keys::*;

const MINUTE: u64 = 60;

/// Both sides of a talk.
struct Two {
    maker: Program,
    taker: Program,
    maker_talk: Talk,
    taker_talk: Talk,
    first: Vec<u8>,
}

impl Two {
    fn new(taker_role: Role) -> Self {
        let world = World::new();
        let maker_role = if taker_role == Role::Buyer {
            Role::Seller
        } else {
            Role::Buyer
        };
        let mut maker = Program::new(&world, maker_role);
        let mut taker = Program::new(&world, taker_role);
        let (maker_account, taker_account) = (maker.node.account, taker.node.account);
        let maker_talk = maker
            .with(|e, c| e.offer(maker_role, maker_account, trade(ETH), c))
            .unwrap();
        let (taker_talk, first) = taker
            .with(|e, c| e.take(taker_role, taker_account, trade(ETH), c))
            .unwrap();
        Self {
            maker,
            taker,
            maker_talk,
            taker_talk,
            first,
        }
    }

    fn tell_maker(&mut self, message: &[u8]) -> Result<Reply, Refusal> {
        let talk = &mut self.maker_talk;
        self.maker.with(|e, c| e.receive(talk, message, c))
    }

    fn tell_taker(&mut self, message: &[u8]) -> Result<Reply, Refusal> {
        let talk = &mut self.taker_talk;
        self.taker.with(|e, c| e.receive(talk, message, c))
    }

    /// Runs the talk to its end. Every message goes through `change`, which gets its number. Gives the messages, and
    /// whether each side has agreed: the maker, then the taker.
    fn run(
        &mut self,
        mut change: impl FnMut(usize, &mut Vec<u8>),
    ) -> Result<(Vec<Vec<u8>>, [bool; 2]), Refusal> {
        let (mut sent, mut agreed) = (Vec::new(), [false; 2]);
        let mut pass = |message: &Vec<u8>| {
            let mut message = message.clone();
            change(sent.len(), &mut message);
            sent.push(message.clone());
            message
        };
        let mut for_maker = vec![self.first.clone()];
        while !for_maker.is_empty() {
            let mut for_taker = Vec::new();
            for message in for_maker.drain(..) {
                let reply = self.tell_maker(&pass(&message))?;
                for_taker.extend(reply.messages);
                agreed[0] |= reply.swap.is_some();
            }
            for message in for_taker {
                let reply = self.tell_taker(&pass(&message))?;
                for_maker.extend(reply.messages);
                agreed[1] |= reply.swap.is_some();
            }
        }
        Ok((sent, agreed))
    }

    fn buyer(&self) -> &Program {
        if self.maker.node.wallet == "buyer" {
            &self.maker
        } else {
            &self.taker
        }
    }

    /// The buyer pays first. So as long as the buyer's program does not have the seller's keys, nothing is ever paid.
    fn assert_nothing_begins(&self, when: &str) {
        let engine = self.buyer().engine.as_ref().unwrap();
        for id in engine.unfinished() {
            assert_eq!(engine.swap(id).unwrap().escrow(), None, "{when}");
        }
    }
}

#[test]
fn a_change_of_any_bit_ends_the_talk() {
    for taker_role in [Role::Buyer, Role::Seller] {
        let (messages, agreed) = Two::new(taker_role).run(|_, _| {}).unwrap();
        assert_eq!(agreed, [true, true]);
        let sizes: Vec<usize> = messages.iter().map(Vec::len).collect();
        let bits: Vec<(usize, usize)> = sizes
            .iter()
            .enumerate()
            .flat_map(|(n, size)| (0..size * 8).map(move |bit| (n, bit)))
            .collect();
        assert_eq!((sizes.len(), &sizes[..3]), (4, &[167, 126, 194][..]));
        on_all_processors(&bits, |(number, bit)| {
            let mut two = Two::new(taker_role);
            let result = two.run(|n, message| {
                if n == *number {
                    message[bit / 8] ^= 1 << (bit % 8);
                }
            });
            let when = format!("bit {bit} of message {}, taken by the {taker_role:?}", number + 1);
            assert!(result.is_err(), "{when}");
            two.assert_nothing_begins(&when);
        });
    }
}

#[test]
fn messages_of_another_length_end_the_talk() {
    for number in 0..4 {
        for change in 0..4 {
            let mut two = Two::new(Role::Buyer);
            let result = two.run(|n, message| {
                if n == number {
                    match change {
                        0 => message.clear(),
                        1 => drop(message.pop()),
                        2 => message.push(0),
                        _ => message.resize(LARGEST_MESSAGE + 1, b'1'),
                    }
                }
            });
            assert_eq!(
                result.unwrap_err(),
                Refusal::WrongMessage,
                "message {number}, change {change}"
            );
            two.assert_nothing_begins("another length");
        }
    }
}

/// The only message with texts in it.
fn seller_keys(text: &str) -> Message {
    Message {
        deal: [1; 32],
        before: [2; 32],
        body: Body::SellerKeys {
            keys: Keys {
                public: [3; 32],
                proof: [4; 64],
                view: [5; 32],
            },
            address: "a".into(),
            reserve: Reserve {
                address: "~!".into(),
                proof: text.into(),
            },
        },
    }
}

#[test]
fn a_text_in_a_message_has_only_letters_digits_and_signs() {
    let read = |text| Message::decode(&seller_keys(text).encode());
    assert_eq!(read("abc"), Some(seller_keys("abc")));
    for text in ["", " ", "a b", "a\n", "a\0", "\u{7f}", "\u{e4}"] {
        assert_eq!(read(text), None, "{text:?}");
    }
}

#[test]
fn a_message_has_at_most_256_kibibytes() {
    assert_eq!(LARGEST_MESSAGE, 262_144);
    let rest = seller_keys("").encode().len();
    for (size, accepted) in [(LARGEST_MESSAGE, true), (LARGEST_MESSAGE + 1, false)] {
        let bytes = seller_keys(&"p".repeat(size - rest)).encode();
        assert_eq!((bytes.len(), Message::decode(&bytes).is_some()), (size, accepted));
    }
}

#[test]
fn only_the_expected_message_is_accepted_and_only_once() {
    // The messages of a whole talk, and of another one between the same two sides
    let (own, _) = Two::new(Role::Buyer).run(|_, _| {}).unwrap();
    for number in 0..4 {
        for (wrong, other) in own.iter().enumerate() {
            // A message from another talk, or one that comes at the wrong time
            let mut two = Two::new(Role::Buyer);
            let result = two.run(|n, message| {
                if n == number {
                    *message = other.clone();
                }
            });
            if (number, wrong) == (0, 0) {
                // Everybody can take an offer. But the old talk's next message does not fit.
                assert!(result.is_err());
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    Refusal::WrongMessage,
                    "{wrong} instead of {number}"
                );
            }
            two.assert_nothing_begins("a wrong message");
        }
    }

    // The same message twice, and any message after the end
    let mut two = Two::new(Role::Buyer);
    let (messages, _) = two.run(|_, _| {}).unwrap();
    for message in &messages {
        assert_eq!(two.tell_maker(message), Err(Refusal::WrongMessage));
        assert_eq!(two.tell_taker(message), Err(Refusal::WrongMessage));
    }
    assert_eq!(
        two.maker.engine.as_ref().unwrap().unfinished(),
        [SwapId(1)],
        "the swap goes on"
    );
    assert_eq!(
        two.taker.engine.as_ref().unwrap().unfinished(),
        [SwapId(1)],
        "the swap goes on"
    );
}

#[test]
fn after_an_error_the_talk_is_over() {
    let mut two = Two::new(Role::Buyer);
    let first = two.first.clone();
    assert_eq!(two.tell_maker(b"nonsense"), Err(Refusal::WrongMessage));
    assert_eq!(
        two.tell_maker(&first),
        Err(Refusal::WrongMessage),
        "the right message comes too late"
    );
}

/// Lets somebody else write one message anew. It names the right deal and the right message before it.
fn rewritten(taker_role: Role, number: usize, change: impl Fn(&mut Body)) -> (Two, Refusal) {
    let mut two = Two::new(taker_role);
    let result = two.run(|n, bytes| {
        if n == number {
            let mut message = Message::decode(bytes).unwrap();
            change(&mut message.body);
            *bytes = message.encode();
        }
    });
    (two, result.unwrap_err())
}

#[test]
fn another_trade_is_refused() {
    let changes: [fn(&mut Trade); 6] = [
        |t| t.omb_amount -= 1,
        |t| t.asset_amount += 1,
        |t| t.asset = TOKEN,
        |t| t.confirmations = 60,
        |t| t.omb_amount = 0,
        |t| t.asset_amount = 0,
    ];
    for change in changes {
        let (_, refusal) = rewritten(Role::Buyer, 0, |body| {
            if let Body::Take { trade, .. } = body {
                change(trade);
            }
        });
        assert_eq!(refusal, Refusal::OtherTrade);
    }
    let (_, refusal) = rewritten(Role::Buyer, 0, |body| {
        if let Body::Take { role, .. } = body {
            *role = Role::Seller;
        }
    });
    assert_eq!(refusal, Refusal::OtherTrade, "two sellers");
}

#[test]
fn bad_accounts_and_random_values_are_refused() {
    let with = |change: fn(&mut EvmAddress, &mut Word)| {
        rewritten(Role::Buyer, 0, |body| {
            if let Body::Take { account, nonce, .. } = body {
                change(account, nonce);
            }
        })
        .1
    };
    assert_eq!(
        with(|account, _| *account = [0; 20]),
        Refusal::Deal(DealError::Address)
    );
    assert_eq!(
        with(|account, _| *account = SELLER),
        Refusal::NotAllowed("both sides have the same account")
    );

    // The taker sends the maker's own random value back.
    let mut two = Two::new(Role::Seller);
    let first = two.first.clone();
    let accept = two.tell_maker(&first).unwrap().messages[0].clone();
    let mut message = Message::decode(&accept).unwrap();
    let Some(Message {
        body: Body::Take { nonce: own, .. },
        ..
    }) = Message::decode(&first)
    else {
        panic!()
    };
    if let Body::Accept { nonce, .. } = &mut message.body {
        *nonce = own;
    }
    assert_eq!(
        two.tell_taker(&message.encode()),
        Err(Refusal::Deal(DealError::Nonce))
    );
}

#[test]
fn an_unusual_time_for_the_opening_is_refused() {
    // The usual time is in 30 minutes. The clocks of both sides may differ.
    for (minutes, fine) in [
        (0, false),
        (4, false),
        (5, true),
        (30, true),
        (50, true),
        (51, false),
        (9999, false),
    ] {
        let mut two = Two::new(Role::Seller);
        let first = two.first.clone();
        let accept = two.tell_maker(&first).unwrap().messages[0].clone();
        let mut message = Message::decode(&accept).unwrap();
        if let Body::Accept { open_by, .. } = &mut message.body {
            assert_eq!(*open_by, START + 30 * MINUTE);
            *open_by = START + minutes * MINUTE;
        }
        let result = two.tell_taker(&message.encode());
        assert_eq!(result.is_ok(), fine, "{minutes} minutes");
        assert!(fine || result == Err(Refusal::UnusualTime));
    }
}

#[test]
fn bad_keys_are_refused() {
    let stranger = SpendShare::generate().unwrap();
    // The proof of somebody else, the wrong role, a point that is none, and a view share of 0
    type Change = fn(&mut Keys, &SpendShare);
    let cases: [(Change, KeyError); 3] = [
        (
            |keys, stranger| keys.public = stranger.public().to_bytes(),
            KeyError::BadProof,
        ),
        (|keys, _| keys.public = [0xff; 32], KeyError::BadPoint),
        (|keys, _| keys.view = [0; 32], KeyError::BadSecret),
    ];
    for (change, expected) in cases {
        for (taker_role, number) in [(Role::Buyer, 2), (Role::Seller, 3)] {
            let (two, refusal) = rewritten(taker_role, number, |body| match body {
                Body::BuyerKeys(keys) | Body::SellerKeys { keys, .. } => change(keys, &stranger),
                _ => panic!("no keys"),
            });
            assert_eq!(refusal, Refusal::Keys(expected));
            two.assert_nothing_begins("bad keys");
        }
    }
}

#[test]
fn the_buyer_wants_to_see_the_omb() {
    for case in 0..3 {
        let mut two = Two::new(Role::Buyer);
        let result = two.run(|n, bytes| {
            if n != 3 {
                return;
            }
            let mut message = Message::decode(bytes).unwrap();
            let text = format!("Ombre Exchange v1 reserve:{}", hex(&message.deal));
            if let Body::SellerKeys { reserve, .. } = &mut message.body {
                *reserve = match case {
                    0 => sim::reserve(OMB - 1, &text),
                    1 => sim::reserve(OMB, &text.replace("reserve:", "reserve: ")), // for another deal
                    _ => sim::reserve(OMB, &text),
                };
            }
            *bytes = message.encode();
        });
        if case == 2 {
            assert_eq!(
                result.unwrap().1,
                [true, true],
                "exactly the agreed amount is enough"
            );
        } else {
            assert_eq!(result.unwrap_err(), Refusal::NoReserve, "case {case}");
            two.assert_nothing_begins("no OMB");
        }
    }
}

#[test]
fn both_programs_must_come_to_the_same_address() {
    // Somebody in the middle has changed the buyer's view share, and repairs the rest of the talk.
    let other = ViewShare::generate().unwrap();
    let mut two = Two::new(Role::Buyer);
    let mut hashes: Vec<Word> = Vec::new();
    let mut true_hash = None;
    let result = two.run(|n, bytes| {
        let mut message = Message::decode(bytes).unwrap();
        if let Body::BuyerKeys(keys) = &mut message.body {
            true_hash = Some(message_hash(bytes));
            keys.view = *other.to_bytes();
        }
        if n == 3 {
            message.before = true_hash.unwrap();
        }
        *bytes = message.encode();
        hashes.push(message_hash(bytes));
    });
    assert_eq!(result.unwrap_err(), Refusal::OtherDeal);
    two.assert_nothing_begins("another address");
}

// ------------------------------------------------------------------------------------ What is not even offered

fn offer(program: &mut Program, trade: Trade) -> Result<(), Refusal> {
    let role = if program.node.wallet == "buyer" {
        Role::Buyer
    } else {
        Role::Seller
    };
    let account = program.node.account;
    let offered = program
        .with(|e, c| e.offer(role, account, trade.clone(), c))
        .map(drop);
    let taken = program.with(|e, c| e.take(role, account, trade, c)).map(drop);
    assert_eq!(offered, taken, "the same rules hold for offers and for takers");
    offered
}

fn not_allowed(result: Result<(), Refusal>) -> &'static str {
    match result {
        Err(Refusal::NotAllowed(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn this_version_starts_no_swap_with_real_money() {
    let world = World::new();
    let mut program = Program::new(&world, Role::Buyer);
    program.profile = ChainProfile::ARBITRUM_ONE;
    program.restart();
    assert_eq!(
        not_allowed(offer(&mut program, trade(ETH))),
        "swaps on this chain are not possible yet"
    );
}

#[test]
fn the_limits_of_the_user_hold() {
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    seller.limits = Limits {
        omb_per_swap: OMB,
        swaps: 1,
        confirmations: vec![(OMB, 60), (2 * OMB, 120)],
    };
    seller.restart();
    let with = |omb_amount, confirmations| Trade {
        omb_amount,
        confirmations,
        ..trade(ETH)
    };
    offer(&mut seller, with(OMB - 1, 20)).unwrap();
    offer(&mut seller, with(OMB, 60)).unwrap();
    offer(&mut seller, with(OMB, 120)).unwrap();
    let more = "your settings want more confirmations for this amount";
    assert_eq!(not_allowed(offer(&mut seller, with(OMB, 20))), more);
    let less = "your settings do not allow this much OMB in one swap";
    assert_eq!(not_allowed(offer(&mut seller, with(OMB + 1, 120))), less);
    let least = PROFILE.least_omb;
    offer(&mut seller, with(least, 20)).unwrap();
    for amount in [1, least - 1] {
        assert_eq!(
            not_allowed(offer(&mut seller, with(amount, 20))),
            "so little OMB is not worth the fees"
        );
    }
    let unknown = "this program does not know this number of confirmations";
    for confirmations in [0, 10, 19, 21, 61, u32::MAX] {
        assert_eq!(
            not_allowed(offer(&mut seller, with(OMB - 1, confirmations))),
            unknown
        );
    }
    let nothing = Err(Refusal::Deal(DealError::Amount));
    assert_eq!(offer(&mut seller, with(0, 20)), nothing);
    assert_eq!(
        offer(
            &mut seller,
            Trade {
                asset_amount: 0,
                ..with(OMB - 1, 20)
            }
        ),
        nothing
    );
    let strange = Trade {
        asset: [7; 20],
        ..with(OMB - 1, 20)
    };
    assert_eq!(
        not_allowed(offer(&mut seller, strange)),
        "this program does not know the asset"
    );

    let limits = Limits {
        omb_per_swap: 0,
        swaps: 0,
        confirmations: vec![],
    };
    assert_eq!(limits.least_confirmations(5), 0);
}

#[test]
fn one_account_is_used_for_one_swap_at_a_time() {
    let mut pair = Pair::new(ETH);
    let used = "something that is not finished uses the account";
    assert_eq!(not_allowed(offer(&mut pair.seller, trade(ETH))), used);
    assert_eq!(not_allowed(offer(&mut pair.buyer, trade(ETH))), used);

    // Two talks at the same time with one account: only the first one becomes a swap.
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    let mut talks = [0, 1].map(|_| {
        let offer = seller
            .with(|e, c| e.offer(Role::Seller, SELLER, trade(ETH), c))
            .unwrap();
        let mut buyer = Program::new(&world, Role::Buyer);
        let (talk, first) = buyer
            .with(|e, c| e.take(Role::Buyer, BUYER, trade(ETH), c))
            .unwrap();
        (offer, buyer, talk, first)
    });
    let results = talks.each_mut().map(|(offer, buyer, talk, first)| {
        let accept = seller.with(|e, c| e.receive(offer, first, c))?;
        let keys = buyer
            .with(|e, c| e.receive(talk, &accept.messages[0], c))
            .unwrap();
        seller.with(|e, c| e.receive(offer, &keys.messages[0], c))
    });
    let [first, second] = results.map(|result| result.map(drop));
    assert_eq!((first, second), (Ok(()), Err(Refusal::NotAllowed(used))));

    // And no more swaps at the same time than the user allows
    seller.limits.swaps = 1;
    seller.restart();
    seller.node.account = [0x51; 20];
    world.borrow_mut().evm.fund([0x51; 20], ONE_ETH, 0);
    let more = "your settings do not allow more swaps at the same time";
    assert_eq!(not_allowed(offer(&mut seller, trade(ETH))), more);
    seller.limits.swaps = 2;
    seller.restart();
    offer(&mut seller, trade(ETH)).unwrap();
}

#[test]
fn a_swap_needs_working_nodes_and_enough_money() {
    let missing = |role, asset, change: fn(&mut World), clock_error| {
        let world = World::new();
        change(&mut world.borrow_mut());
        let mut program = Program::new(&world, role);
        program.clock_error = clock_error;
        offer(&mut program, trade(asset))
    };
    let waits = |what| Err(Refusal::NotPrepared(what));

    // The clocks: ten minutes of difference are fine, one second more is not.
    for error in [600, -600] {
        assert_eq!(missing(Role::Buyer, ETH, |_| {}, error), Ok(()));
        assert_eq!(
            missing(Role::Buyer, ETH, |_| {}, error + error.signum()),
            waits(Waiting::Clock)
        );
    }
    let stopped = |world: &mut World| {
        world.evm.stopped = true;
        world.advance(START + 601);
        world.evm.latest_time = START + 601; // the clock is right, but there are no blocks
    };
    assert_eq!(missing(Role::Seller, ETH, stopped, 0), waits(Waiting::Clock));

    // The money for the fees and, on the buyer's side, for the payment
    let [with_eth, with_token] = [ETH, TOKEN].map(|asset| least_fees(Role::Buyer, asset));
    let seller = least_fees(Role::Seller, ETH);
    for (role, asset, eth, tokens, expected) in [
        (Role::Buyer, ETH, with_eth + PRICE, 0, Ok(())),
        (Role::Buyer, ETH, with_eth + PRICE - 1, 0, waits(Waiting::Fees)),
        (Role::Buyer, TOKEN, with_token, PRICE, Ok(())),
        (Role::Buyer, TOKEN, with_token - 1, PRICE, waits(Waiting::Fees)),
        (Role::Buyer, TOKEN, with_token, PRICE - 1, waits(Waiting::Funds)),
        (Role::Seller, ETH, seller, 0, Ok(())),
        (Role::Seller, TOKEN, seller, 0, Ok(())),
        (Role::Seller, TOKEN, seller - 1, 0, waits(Waiting::Fees)),
    ] {
        let world = World::new();
        let mut program = Program::new(&world, role);
        world.borrow_mut().evm.fund(program.node.account, eth, tokens);
        assert_eq!(
            offer(&mut program, trade(asset)),
            expected,
            "{role:?} with {eth} and {tokens}"
        );
    }

    // The nodes
    assert!(matches!(
        missing(Role::Buyer, ETH, |world| world.evm.silent = [BUYER].into(), 0),
        Err(Refusal::NoAnswer(_))
    ));
    let silent = |world: &mut World| world.ombre.silent = ["buyer".into()].into();
    assert_eq!(missing(Role::Buyer, ETH, silent, 0), waits(Waiting::OmbreNode));

    // The signers of the checkpoints: the last final block can have 30 more on top. Nobody can swap without them,
    // unless this Ombre has none at all.
    let old = |world: &mut World| world.ombre.fixed = world.ombre.height - 31;
    let too_old = |world: &mut World| world.ombre.fixed = world.ombre.height - 32;
    let without = |world: &mut World| {
        world.ombre.fixed = 0;
        world.ombre.signers = Signers::Nobody;
    };
    let unsure = |world: &mut World| world.ombre.unsure = ["buyer".into(), "seller".into()].into();
    for role in [Role::Buyer, Role::Seller] {
        assert_eq!(missing(role, ETH, old, 0), Ok(()));
        assert_eq!(missing(role, ETH, too_old, 0), waits(Waiting::Checkpoint));
        assert_eq!(missing(role, ETH, unsure, 0), waits(Waiting::Checkpoint));
        assert_eq!(missing(role, ETH, without, 0), Ok(()));
    }
}

#[test]
fn the_same_omb_are_not_promised_twice() {
    // The wallet has exactly twice the amount. So there can be two swaps at once, and not a third one.
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    world
        .borrow_mut()
        .ombre
        .coins
        .retain(|coin| coin.owner != "seller");
    world.borrow_mut().ombre.fund("seller", 2 * OMB);
    for n in 1..=3u8 {
        let account = [n; 20];
        world.borrow_mut().evm.fund(account, ONE_ETH, 0);
        seller.node.account = account;
        let mut buyer = Program::new(&world, Role::Buyer);
        let offered = seller.with(|e, c| e.offer(Role::Seller, account, trade(ETH), c));
        if n == 3 {
            assert_eq!(offered.map(drop), Err(Refusal::NotPrepared(Waiting::Funds)));
        } else {
            assert!(offered.is_ok());
            talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
        }
    }
}

#[test]
fn only_omb_that_are_still_to_be_paid_count_as_promised() {
    // Every coin has the agreed amount. The buyer's wallet has one, and the seller's has two.
    let world = World::new();
    {
        let world = &mut *world.borrow_mut();
        world.ombre.coins.clear();
        for wallet in ["buyer", "seller", "seller"] {
            world.ombre.fund(wallet, OMB);
        }
        world.evm.fund([9; 20], ONE_ETH, 0);
    }
    let mut buyer = Program::new(&world, Role::Buyer);
    let mut seller = Program::new(&world, Role::Seller);
    let ids = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
    let offers_again = |program: &mut Program| {
        let own = std::mem::replace(&mut program.node.account, [9; 20]);
        let result = program.with(|e, c| e.offer(Role::Seller, [9; 20], trade(ETH), c).map(drop));
        program.node.account = own;
        result
    };
    // The buyer of one swap can be the seller of another one: the coming OMB are not promised to anybody.
    assert_eq!(offers_again(&mut buyer), Ok(()));
    let mut pair = Pair {
        world,
        buyer,
        seller,
        asset: ETH,
        ids: [ids[1], ids[0]],
    };
    pair.run(0, 20 * MINUTE, |_, _| [true, true]);
    assert!(pair.payment().is_some());
    // The wallet does not show the OMB of a payment that is out. So they must not be subtracted once more.
    assert_eq!(offers_again(&mut pair.seller), Ok(()));
}

#[test]
fn a_wrong_ombre_node_is_not_trusted() {
    /// The node of another network, of another coin, or one that is still loading blocks
    struct Wrong(Node, u8);
    impl Ombre for Wrong {
        fn node(&mut self) -> Result<OmbreNode, NoAnswer> {
            let mut node = self.0.node()?;
            match self.1 {
                0 => node.nettype = "mainnet".into(),
                1 => node.genesis = [0x41; 32],
                _ => node.synchronized = false,
            }
            Ok(node)
        }
        fn fixed(&mut self) -> Result<Option<u64>, NoAnswer> {
            self.0.fixed()
        }
        fn new_address(&mut self) -> Result<String, NoAnswer> {
            self.0.new_address()
        }
        fn balance(&mut self) -> Result<u64, NoAnswer> {
            self.0.balance()
        }
        fn prove_reserve(&mut self, amount: u64, message: &str) -> Result<Reserve, NoAnswer> {
            self.0.prove_reserve(amount, message)
        }
        fn check_reserve(&mut self, reserve: &Reserve, message: &str) -> Result<u64, NoAnswer> {
            self.0.check_reserve(reserve, message)
        }
        fn incoming(&mut self, watch: &Watch<'_>) -> Result<Vec<Incoming>, NoAnswer> {
            self.0.incoming(watch)
        }
        fn make_payment(&mut self, address: &str, amount: u64) -> Result<Payment, NoAnswer> {
            self.0.make_payment(address, amount)
        }
        fn send_payment(&mut self, payment: &Payment) -> Result<Sending, NoAnswer> {
            self.0.send_payment(payment)
        }
        fn collect(
            &mut self,
            w: &Watch<'_>,
            key: &JointSpendKey,
            to: &str,
        ) -> Result<Option<Word>, NoAnswer> {
            self.0.collect(w, key, to)
        }
    }
    for case in 0..3 {
        let world = World::new();
        let mut program = Program::new(&world, Role::Seller);
        let (mut evm, mut ombre) = (program.node.clone(), Wrong(program.node.clone(), case));
        let mut chains = Chains {
            evm: &mut evm,
            ombre: &mut ombre,
            clock: START,
        };
        let engine = program.engine.as_mut().unwrap();
        let result = engine
            .offer(Role::Seller, SELLER, trade(ETH), &mut chains)
            .map(drop);
        assert_eq!(
            result,
            Err(Refusal::NotPrepared(Waiting::OmbreNode)),
            "case {case}"
        );
    }
}

#[test]
fn a_swap_can_be_cancelled_until_this_side_pays() {
    // The buyer, before the escrow is open
    let mut pair = Pair::new(ETH);
    let id = pair.ids[0];
    pair.buyer.with(|e, c| e.cancel(id, c.clock)).unwrap();
    pair.run(0, 2 * 3600, |_, _| [true, true]);
    assert_eq!(pair.outcomes(), [Some(Outcome::NothingPaid); 2]);
    assert_eq!(pair.changes(), NOTHING);

    // The seller, after the escrow is open. The buyer gets the payment back.
    let mut pair = Pair::new(ETH);
    let [buyer, seller] = pair.ids;
    pair.run(0, 5 * MINUTE, |_, _| [true, true]);
    assert_eq!(
        pair.buyer.with(|e, c| e.cancel(buyer, c.clock)),
        Err(EngineError::TooLate)
    );
    pair.seller.with(|e, c| e.cancel(seller, c.clock)).unwrap();
    pair.run(6 * MINUTE, 3 * 3600, |_, _| [true, true]);
    assert_eq!(
        pair.outcomes(),
        [Some(Outcome::Returned), Some(Outcome::NothingPaid)]
    );
    assert_eq!(pair.changes(), NOTHING);

    // The seller, after the OMB payment
    let mut pair = Pair::new(ETH);
    pair.run(0, 20 * MINUTE, |_, _| [true, true]);
    assert_eq!(
        pair.seller.with(|e, c| e.cancel(seller, c.clock)),
        Err(EngineError::TooLate)
    );
    assert_eq!(
        pair.seller.with(|e, c| e.cancel(SwapId(9), c.clock)),
        Err(EngineError::UnknownSwap)
    );
}

#[test]
fn every_reason_has_a_text_of_its_own() {
    let waiting = [
        Waiting::Keys,
        Waiting::EvmNode,
        Waiting::OmbreNode,
        Waiting::Transaction(Call::Approve(1)),
        Waiting::Transaction(Call::Open),
        Waiting::Transaction(Call::Ready),
        Waiting::Transaction(Call::Claim),
        Waiting::Transaction(Call::Refund),
        Waiting::Transaction(Call::Payout),
        Waiting::Transaction(Call::PayoutTo([1; 20])),
        Waiting::Transaction(Call::Deposit([1; 32])),
        Waiting::Transaction(Call::Force([1; 32])),
        Waiting::NextTry(Call::Payout),
        Waiting::Clock,
        Waiting::Funds,
        Waiting::Fees,
        Waiting::EthereumFees,
        Waiting::Wallet,
        Waiting::Opening,
        Waiting::Final,
        Waiting::Omb,
        Waiting::Confirmations,
        Waiting::Chain,
        Waiting::Ready,
        Waiting::Claim,
        Waiting::Refund,
        Waiting::Collecting,
    ];
    let refusals = [
        Refusal::WrongMessage,
        Refusal::OtherTrade,
        Refusal::OtherDeal,
        Refusal::UnusualTime,
        Refusal::Deal(DealError::Amount),
        Refusal::Keys(KeyError::NoRandomness),
        Refusal::NoReserve,
        Refusal::NotAllowed("not allowed"),
        Refusal::NotPrepared(Waiting::Fees),
        Refusal::NoAnswer(NoAnswer("timeout".into())),
        Refusal::Engine(EngineError::UnknownSwap),
        Refusal::Engine(EngineError::TooLate),
        Refusal::Engine(EngineError::Contradiction("a contradiction")),
    ];
    let texts = waiting.iter().map(ToString::to_string);
    let mut texts: Vec<String> = texts.chain(refusals.iter().map(ToString::to_string)).collect();
    assert!(texts.iter().all(|text| text.len() > 5), "{texts:?}");
    let count = texts.len();
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), count, "two reasons with the same text: {texts:?}");
}

#[test]
fn a_talk_that_breaks_off_leaves_nothing_behind() {
    let mut two = Two::new(Role::Buyer);
    let first = two.first.clone();
    let accept = two.tell_maker(&first).unwrap().messages[0].clone();
    two.tell_taker(&accept).unwrap();
    assert_eq!(
        two.taker.engine.as_ref().unwrap().unfinished(),
        [SwapId(1)],
        "the buyer has made keys"
    );
    let Two {
        mut taker,
        taker_talk,
        ..
    } = two;
    taker.with(|e, c| e.hang_up(taker_talk, c.clock)).unwrap();
    assert_eq!(taker.outcome(SwapId(1)), Some(Outcome::NothingPaid));
    offer(&mut taker, trade(ETH)).unwrap();
}

#[test]
fn a_talk_without_an_answer_ends_when_the_escrow_would_have_to_be_open() {
    let mut two = Two::new(Role::Buyer);
    let first = two.first.clone();
    let accept = two.tell_maker(&first).unwrap().messages[0].clone();
    two.tell_taker(&accept).unwrap();
    for (age, expected) in [
        (0, Step::Waiting(Waiting::Keys)),
        (30 * MINUTE, Step::Waiting(Waiting::Keys)),
        (30 * MINUTE + 1, Step::Moved),
        (30 * MINUTE + 2, Step::Finished(Outcome::NothingPaid)),
    ] {
        two.taker.node.world.borrow_mut().advance(START + age);
        let step = two.taker.with(|e, c| e.step(SwapId(1), c));
        assert_eq!(step, Ok(expected), "after {age} seconds");
    }
}
