// SPDX-License-Identifier: BSD-3-Clause
//! Thousands of random worlds, in which many things go wrong at once. Every world follows from its number, so a failure
//! can be repeated with `SEED=1234`. `WORLDS=50000` tries more of them.

mod sim;
use sim::evm::TOKEN;
use sim::ombre::Signers;
use sim::*;
use std::sync::atomic::{AtomicU32, Ordering};
use swap_engine::*;
use swap_keys::Role;

const MINUTE: u64 = 60;

/// SplitMix64: simple, and the same on every computer.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from `from` up to, but not including, `to`.
    fn pick(&mut self, from: u64, to: u64) -> u64 {
        from + self.next() % (to - from)
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.pick(0, n) == 0
    }

    /// Some minutes in which something happens or does not work.
    fn some_time(&mut self, longest: u64) -> (u64, u64) {
        let begin = if self.one_in(2) {
            self.pick(0, 100)
        } else {
            self.pick(0, 4000)
        };
        (begin, begin + self.pick(1, longest))
    }
}

/// What does not work in this world, without anybody's bad will.
struct Trouble {
    outage: (u64, u64),
    ethereum_full: (u64, u64),
    undone: u64,
    omb_undone: u64,
    fees: (u64, u64),
    high_price: u128,
    paused: (u64, u64),
    silent: [(u64, u64); 4],
    /// When Ombre's checkpoint signers are away, unless there are none at all.
    away: Option<(u64, u64)>,
    /// When one of the two cannot find out what they have decided.
    unsure: [(u64, u64); 2],
    lost: Vec<usize>,
}

impl Trouble {
    fn new(r: &mut Random, world: &mut World) -> Self {
        world.evm.finality = r.pick(600, 1800);
        world.evm.ahead = r.pick(0, 3600) as i64 * i64::from(r.one_in(3));
        world.ombre.block_time = if r.one_in(4) {
            r.pick(60, 1200)
        } else {
            r.pick(30, 90)
        };
        let none = (u64::MAX, u64::MAX);
        let away = (!r.one_in(4)).then(|| if r.one_in(2) { r.some_time(300) } else { none });
        let mut maybe = |longest| if r.one_in(2) { r.some_time(longest) } else { none };
        Self {
            away,
            outage: maybe(470),
            ethereum_full: maybe(300),
            fees: maybe(300),
            paused: maybe(3000),
            silent: [maybe(200), maybe(200), maybe(200), maybe(200)],
            unsure: [maybe(200), maybe(200)],
            high_price: [95_000_000, 3_000_000_000][r.pick(0, 2) as usize],
            undone: r.pick(0, 200),
            omb_undone: r.pick(0, 200),
            lost: Vec::new(),
        }
    }

    fn happen(&mut self, minute: u64, world: &mut World) {
        let now = |(from, to): (u64, u64)| (from..to).contains(&minute);
        world.evm.stopped = now(self.outage);
        world.evm.paused = now(self.paused);
        world.evm.gas_price = if now(self.fees) {
            self.high_price
        } else {
            20_000_000
        };
        world.evm.ethereum_full = now(self.ethereum_full);
        world.evm.ethereum_price = [1, 3, 7, 2][minute as usize / 50 % 4] * 1_000_000_000;
        if minute == self.undone {
            self.lost = world.evm.undo();
        }
        // Undone transactions come back, unless the sequencer has stopped. Then the programs must send them again.
        for number in self.lost.drain(..) {
            world.evm.send(number);
        }
        world.ombre.signers = match self.away {
            None => Signers::Nobody,
            Some(away) if now(away) => Signers::Away,
            Some(_) => Signers::AtWork,
        };
        let unsure = ["buyer", "seller"].into_iter().zip(self.unsure);
        let unsure = unsure.filter(|(_, time)| now(*time));
        world.ombre.unsure = unsure.map(|(wallet, _)| wallet.into()).collect();
        if minute == self.omb_undone {
            let blocks = world.ombre.open_blocks().min(9);
            world.ombre.undo(blocks);
        }
        let mut set = |silent: bool, account, wallet: &str, evm: bool| {
            if evm && silent {
                world.evm.silent.insert(account);
            } else if evm {
                world.evm.silent.remove(&account);
            } else if silent {
                world.ombre.silent.insert(wallet.into());
            } else {
                world.ombre.silent.remove(wallet);
            }
        };
        set(now(self.silent[0]), BUYER, "buyer", true);
        set(now(self.silent[1]), SELLER, "seller", true);
        set(now(self.silent[2]), BUYER, "buyer", false);
        set(now(self.silent[3]), SELLER, "seller", false);
    }
}

fn from_environment(name: &str) -> Option<u64> {
    std::env::var(name).ok().map(|number| number.parse().unwrap())
}

/// Runs a test in many worlds, on all processors.
fn worlds(test: impl Fn(u64, Random) + Sync) {
    if let Some(seed) = from_environment("SEED") {
        return test(seed, Random(seed));
    }
    let count = from_environment("WORLDS").unwrap_or(1500);
    let next = std::sync::atomic::AtomicU64::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= count {
                        break;
                    }
                    test(seed, Random(seed));
                }
            });
        }
    });
}

/// Kills a program now and then.
fn maybe_kill(r: &mut Random, program: &Program) {
    if r.one_in(20) {
        program.node.killer.left.set(Some(r.pick(0, 40) as u32));
    }
}

#[test]
fn two_honest_programs() {
    let ends = [const { AtomicU32::new(0) }; 3];
    worlds(|seed, mut r| {
        let mut pair = Pair::new(if r.one_in(2) { ETH } else { TOKEN });
        let mut trouble = Trouble::new(&mut r, &mut pair.world.borrow_mut());
        // Each program is away once, but the buyer not before the decision is made.
        let away = [
            (r.pick(300, 4000), r.pick(0, 1200)),
            (r.pick(0, 4000), r.pick(0, 1200)),
        ];
        pair.run(0, 130 * HOUR, |age, pair| {
            let minute = age / MINUTE;
            trouble.happen(minute, &mut pair.world.borrow_mut());
            maybe_kill(&mut r, &pair.buyer);
            maybe_kill(&mut r, &pair.seller);
            away.map(|(from, long)| !(from..from + long).contains(&minute))
        });
        pair.assert_fair(&format!("world {seed}"));
        let end = match pair.outcomes()[1] {
            Some(Outcome::Swapped) => 0,
            Some(Outcome::Returned) => 1,
            _ => 2,
        };
        ends[end].fetch_add(1, Ordering::Relaxed);
    });
    let ends = ends.map(AtomicU32::into_inner);
    println!(
        "{} swapped, {} returned, {} never paid",
        ends[0], ends[1], ends[2]
    );
    // Every end must come up. Otherwise the worlds would be too friendly or too hostile.
    assert!(
        from_environment("SEED").is_some() || ends.iter().all(|count| *count > 20),
        "{ends:?}"
    );
}

#[test]
fn an_honest_buyer_and_a_dishonest_seller() {
    let ends = [const { AtomicU32::new(0) }; 2];
    worlds(|seed, mut r| {
        let mut duel = Duel::new(Role::Seller, if r.one_in(2) { ETH } else { TOKEN });
        let mut trouble = Trouble::new(&mut r, &mut duel.world.borrow_mut());
        // The buyer opens at the start. This test is about what follows.
        trouble.silent[0].0 = trouble.silent[0].0.max(3);
        let pays = r.pick(5, 200);
        let amount = if r.one_in(5) { r.pick(1, 2 * OMB) } else { OMB };
        let pays = if r.one_in(5) {
            None
        } else {
            Some(if r.one_in(5) { pays * 9 } else { pays })
        };
        // The dishonest seller works together with the sequencer.
        let ignores = r.one_in(3).then(|| r.pick(5, 300));
        if ignores.is_some() {
            // Against that, the buyer needs a working node of the EVM chain before the safe deadline, and Ethereum.
            trouble.silent[0] = (u64::MAX, u64::MAX);
            trouble.ethereum_full = (u64::MAX, u64::MAX);
        }
        // Somebody with most of Ombre's computers can also undo everything that is not final. If this Ombre has no
        // signers, nothing helps against that but waiting for even more blocks.
        let rewrites = (trouble.away.is_some() && r.one_in(2)).then(|| r.pick(5, 300));
        // The buyer stays until the refund or `ready` is in a block for sure, and may be away later. If it takes the
        // way through Ethereum, the program must be there after a day, to force it in.
        let away = (r.pick(300, 4000), r.pick(0, 1200));
        let mut r = Random(r.next());
        duel.run(0, 130 * HOUR, |age, world, seller| {
            let minute = age / MINUTE;
            trouble.happen(minute, world);
            if ignores.is_some_and(|from| minute == from) {
                world.evm.ignored.insert(BUYER);
            }
            if rewrites == Some(minute) {
                world.ombre.rewrite("seller");
            }
            if pays == Some(minute) && world.ombre.balance("seller") >= amount {
                world.ombre.pay_now("seller", &seller.address, amount);
            }
            if r.one_in(3) {
                match seller.state(world) {
                    EscrowState::Ready => seller.call(world, Call::Claim),
                    // It would be a mistake to show `b` before it is the seller's turn.
                    EscrowState::Open if age > 30 * HOUR + 2 * MINUTE => seller.call(world, Call::Claim),
                    _ => {}
                }
            }
            seller.steal(world);
            !(away.0..away.0 + away.1).contains(&minute) || world.evm.waits(BUYER)
        });
        let (asset, omb) = duel.change();
        let when = format!("world {seed}: {:?} {asset} {omb}", duel.outcome());
        match duel.outcome() {
            Some(Outcome::Swapped) => assert_eq!((asset, omb), SWAPPED[0], "{when}"),
            Some(Outcome::Returned | Outcome::NothingPaid) => assert_eq!((asset, omb), (0, 0), "{when}"),
            _ => panic!("{when}"),
        }
        ends[usize::from(asset == 0)].fetch_add(1, Ordering::Relaxed);
    });
    let ends = ends.map(AtomicU32::into_inner);
    println!("{} swapped, {} returned", ends[0], ends[1]);
    assert!(
        from_environment("SEED").is_some() || ends.iter().all(|count| *count > 20),
        "{ends:?}"
    );
}

#[test]
fn an_honest_seller_and_a_dishonest_buyer() {
    let ends = [const { AtomicU32::new(0) }; 3];
    worlds(|seed, mut r| {
        let mut duel = Duel::new(Role::Buyer, if r.one_in(2) { ETH } else { TOKEN });
        let mut trouble = Trouble::new(&mut r, &mut duel.world.borrow_mut());
        let opens = r.pick(0, 30);
        // Some dishonest buyers do not come back after T2. If the seller misses the claim, too, everything stays
        // locked.
        let gives_up = r.one_in(4);
        let away = if gives_up && r.one_in(2) {
            (r.pick(1000, 1800), r.pick(1200, 2000))
        } else {
            (r.pick(0, 4000), r.pick(0, 2000))
        };
        let refunds = r.pick(5, 4500);
        let confirms = if r.one_in(2) {
            r.pick(5, 100)
        } else {
            r.pick(5, 4500)
        };
        let mut r = Random(r.next());
        duel.run(0, 130 * HOUR, |age, world, buyer| {
            let minute = age / MINUTE;
            trouble.happen(minute, world);
            if minute == opens {
                buyer.open(world);
            }
            if minute == confirms {
                buyer.call(world, Call::Ready);
            }
            // The dishonest buyer tries a refund at some time, and most of them again and again after T2.
            let state = buyer.state(world);
            let open = matches!(state, EscrowState::Open | EscrowState::Ready);
            if minute == refunds || (open && !gives_up && minute > 3500 && r.one_in(50)) {
                buyer.call(world, Call::Refund);
            }
            buyer.steal(world);
            !(away.0..away.0 + away.1).contains(&minute)
        });
        let world = duel.world.borrow();
        let (asset, omb) = duel.change();
        let when = format!("world {seed}: {:?} {asset} {omb}", duel.outcome());
        let end = match duel.outcome() {
            Some(Outcome::Swapped) => {
                assert_eq!((asset, omb), SWAPPED[1], "{when}");
                0
            }
            Some(Outcome::Returned | Outcome::NothingPaid) => {
                assert_eq!((asset, omb), (0, 0), "{when}");
                1
            }
            None => {
                assert_eq!(world.ombre.owned(&duel.cheater.address), OMB, "{when}");
                2
            }
            _ => panic!("{when}"),
        };
        ends[end].fetch_add(1, Ordering::Relaxed);
    });
    let ends = ends.map(AtomicU32::into_inner);
    println!(
        "{} swapped, {} returned or never paid, {} locked",
        ends[0], ends[1], ends[2]
    );
    assert!(
        from_environment("SEED").is_some() || ends.iter().all(|count| *count > 5),
        "{ends:?}"
    );
}
