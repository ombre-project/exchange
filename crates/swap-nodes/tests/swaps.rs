// SPDX-License-Identifier: BSD-3-Clause
//! Whole swaps with real programs: Anvil with the contracts, ombred, and ombre-wallet-rpc.
//!
//! With the environment variable `TRACE` and the option `--nocapture`, they show what both sides do.

mod lab;
use lab::evm::*;
use lab::ombre::{OMB, Ombred, nobody};
use lab::signers::hash_at;
use lab::world::*;
use lab::{Relay, pass_on};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};
use swap_engine::*;
use swap_keys::{EvmAddress, Role};

/// A world, and the programs of a buyer and of a seller.
struct Stage {
    world: World,
    access: [Access; 2],
    buyer: Party,
    seller: Party,
    /// What both have before the swap.
    before: [Wealth; 2],
    /// The number of the swap for the buyer and for the seller.
    ids: [SwapId; 2],
    asset: EvmAddress,
}

/// What somebody has: ETH, tokens and OMB.
type Wealth = (u128, u128, u64);

impl Stage {
    fn new(name: &str) -> Self {
        Self::on(World::new(name))
    }

    fn on(world: World) -> Self {
        let access = ["buyer", "seller"].map(|name| world.access(name));
        let [buyer, seller] = access
            .each_ref()
            .map(|access| Party::open(&access.config, world.time));
        let mut stage = Self {
            world,
            access,
            buyer,
            seller,
            before: [(0, 0, 0); 2],
            ids: [SwapId(0); 2],
            asset: ETH,
        };
        stage.before = stage.wealth();
        stage
    }

    fn wealth(&mut self) -> [Wealth; 2] {
        let world = &self.world;
        [&mut self.buyer, &mut self.seller].map(|party| {
            let account = party.account;
            let tokens = world.arbitrum.tokens(world.token, account);
            (
                world.arbitrum.eth(account),
                tokens,
                party.ombre.balance().unwrap(),
            )
        })
    }

    /// Both programs agree on a swap.
    fn talk(&mut self, taker: Role, asset: EvmAddress) {
        let (trade, now) = (trade(asset), self.world.time);
        self.ids = if taker == Role::Buyer {
            let [seller, buyer] = talk(&mut self.seller, &mut self.buyer, taker, &trade, now);
            [buyer, seller]
        } else {
            talk(&mut self.buyer, &mut self.seller, taker, &trade, now)
        };
        self.asset = asset;
    }

    fn outcomes(&self) -> [Option<Outcome>; 2] {
        [self.buyer.outcome(self.ids[0]), self.seller.outcome(self.ids[1])]
    }

    /// Lets both programs work, or only one of them. Gives what they wait for.
    fn work(&mut self, there: [bool; 2]) -> [Option<Step>; 2] {
        let now = self.world.time;
        let step = |party: &mut Party| party.work(now).pop().map(|(_, step)| step);
        [
            there[0].then(|| step(&mut self.buyer)).flatten(),
            there[1].then(|| step(&mut self.seller)).flatten(),
        ]
    }

    /// Lets time pass, and both programs work after every `pause` minutes. Stops when both have come to an end.
    fn run(&mut self, minutes: u64, pause: u64, there: [bool; 2]) {
        for _ in 0..minutes / pause {
            let steps = self.work(there);
            if std::env::var("TRACE").is_ok() {
                self.tell(steps);
            }
            if self.outcomes().iter().all(Option::is_some) {
                return;
            }
            self.world.minutes(pause);
        }
        self.work(there);
    }

    /// Shows what both sides wait for.
    fn tell(&self, steps: [Option<Step>; 2]) {
        let minute = (self.world.time - START - HOUR) / MINUTE;
        for (name, step) in ["buyer", "seller"].into_iter().zip(steps) {
            let text = match step {
                Some(Step::Waiting(what)) => format!("waits {what}"),
                Some(step) => format!("{step:?}"),
                None => "does nothing".into(),
            };
            println!("minute {minute:4}  {name:6}  {text}");
        }
    }

    /// Both have come to this end, and have what goes with it. Fees are small.
    fn expect(&mut self, outcomes: [Outcome; 2]) {
        assert_eq!(self.outcomes(), outcomes.map(Some));
        self.world.ombre.mine(10, &nobody()); // so that nobody waits for any change
        let after = self.wealth();
        let price = PRICE as i128;
        let expected = match outcomes[0] {
            Outcome::Swapped => [(-price, AMOUNT as i128), (price, -(AMOUNT as i128))],
            _ => [(0, 0), (0, 0)],
        };
        for (side, (asset, omb)) in expected.into_iter().enumerate() {
            let (before, after) = (self.before[side], after[side]);
            println!("side {side} had {before:?} (wei, tokens, OMB) and has {after:?}");
            let (change, fees) = if self.asset == ETH {
                // Fees are paid in the same asset, so this is about all of it.
                (asset, before.0 as i128 + asset - after.0 as i128)
            } else {
                (
                    after.1 as i128 - before.1 as i128,
                    before.0 as i128 - after.0 as i128,
                )
            };
            assert_eq!(change, asset, "side {side}");
            assert!(
                (0..ONE_ETH as i128 / 100).contains(&fees),
                "side {side}: {fees} wei for fees"
            );
            // The program keeps a tenth of an OMB for the fees of a payment, and does not count it.
            let change = i128::from(after.2) - i128::from(before.2);
            let missing = omb - change;
            assert!(
                (0..OMB as i128 / 9).contains(&missing),
                "side {side}: {change} OMB instead of {omb}"
            );
        }
        self.before = after;
    }
}

const SWAPPED: [Outcome; 2] = [Outcome::Swapped; 2];
const BOTH: [bool; 2] = [true, true];

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn two_swaps_go_well() {
    let mut stage = Stage::new("well");
    stage.talk(Role::Buyer, ETH);
    stage.run(100, 1, BOTH);
    stage.expect(SWAPPED);
    // The next one is with a token, and the buyer makes the offer. Both programs use the same accounts again.
    let token = stage.world.token;
    stage.talk(Role::Seller, token);
    stage.run(100, 1, BOTH);
    stage.expect(SWAPPED);
    // Nobody needed Ethereum for that.
    for party in [&stage.buyer, &stage.seller] {
        assert_eq!(stage.world.ethereum.eth(party.payer), ONE_ETH);
    }
    assert!(
        stage
            .access
            .iter()
            .all(|access| access.relays[0].asked.lock().unwrap().len() > 100)
    );
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn swaps_wait_for_the_checkpoint_signers() {
    let mut stage = Stage::on(World::with_signers("signers"));
    stage.talk(Role::Buyer, ETH);
    stage.run(100, 1, BOTH);
    stage.expect(SWAPPED);

    // The signers go away when the OMB are on their way, and come back after two hours.
    let begin = |stage: &mut Stage| {
        stage.world.minutes(5);
        stage.talk(Role::Buyer, ETH);
        let paid = |stage: &Stage| stage.seller.engine.swap(stage.ids[1]).unwrap().omb_payment();
        while paid(stage).is_none() {
            stage.run(1, 1, BOTH);
        }
        stage.world.at_work = false;
        stage.run(90, 5, BOTH);
        let waits = Some(Step::Waiting(Waiting::Checkpoint));
        assert_eq!(stage.work(BOTH)[0], waits);
    };
    begin(&mut stage);
    stage.world.at_work = true;
    stage.run(100, 5, BOTH);
    stage.expect(SWAPPED);

    // This time they come back too late. The payments go back after four hours, and nobody can begin another swap.
    begin(&mut stage);
    stage.run(200, 5, BOTH);
    let collected = Some(Step::Waiting(Waiting::Collecting));
    assert_eq!(stage.work(BOTH)[1], collected, "Ombre can still undo that");
    assert_eq!(stage.outcomes(), [Some(Outcome::Returned), None]);
    let (account, now) = (stage.buyer.account, stage.world.time);
    let offer = stage
        .buyer
        .with(now, |e, c| e.offer(Role::Buyer, account, trade(ETH), c));
    assert!(matches!(offer, Err(Refusal::NotPrepared(Waiting::Checkpoint))));
    stage.world.at_work = true;
    stage.run(15, 5, BOTH);
    stage.expect([Outcome::Returned; 2]);
}

/// Somebody with more computers than everybody else, who mines a branch of his own. There, the seller pays nothing.
struct Rival {
    node: Ombred,
    /// Where his branch begins.
    from: u64,
}

impl Rival {
    fn new(stage: &Stage) -> Self {
        let folder = stage.world.folder.join("rival");
        copy(template(), &folder);
        let node = Ombred::start(&folder);
        node.sees(&stage.world.ombre, node.height());
        let from = node.height();
        assert_eq!(from, stage.world.ombre.height());
        Self { node, from }
    }

    /// Shows the others a branch with more work than theirs. Says whether they follow it.
    fn attacks(&self, stage: &Stage) -> bool {
        let honest = &stage.world.ombre;
        let more = honest.height() + 10 - self.node.height();
        self.node.mine(more, &nobody());
        honest.sees(&self.node, self.from);
        // He has spent the same coins in his branch. So whoever follows it cannot use the payment any more.
        honest.forget();
        hash_at(honest, self.from) == hash_at(&self.node, self.from)
    }
}

/// Begins a swap, and lets a rival mine. Goes on until the buyer waits for this.
fn with_a_rival(name: &str, signers_are_at_work: bool, until: Waiting) -> (Stage, Rival) {
    let mut stage = Stage::on(World::with_signers(name));
    let rival = Rival::new(&stage);
    stage.world.at_work = signers_are_at_work;
    stage.talk(Role::Buyer, ETH);
    for _ in 0..60 {
        if stage.work(BOTH)[0] == Some(Step::Waiting(until)) {
            return (stage, rival);
        }
        stage.world.minutes(1);
    }
    panic!("the buyer does not wait {until}");
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn a_seller_who_rewrites_ombre_after_the_checkpoint() {
    // The buyer has confirmed the OMB. Now the seller wants to have them back, and the payment as well.
    let (mut stage, rival) = with_a_rival("too-late", true, Waiting::Claim);
    assert!(!rival.attacks(&stage), "a signed block stays");
    stage.run(100, 1, BOTH);
    stage.expect(SWAPPED);
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn a_seller_who_rewrites_ombre_before_the_checkpoint() {
    // The payment has its confirmations. That is not enough, because no checkpoint covers it.
    let (mut stage, rival) = with_a_rival("in-time", false, Waiting::Checkpoint);
    assert!(rival.attacks(&stage), "the chain with more work counts");
    // The signers come back, and decide on the new chain. So the buyer takes the payment back.
    stage.world.at_work = true;
    let alone = [true, false];
    assert_eq!(stage.work(alone)[0], Some(Step::Waiting(Waiting::Omb)));
    stage.run(150, 5, alone);
    assert_eq!(stage.outcomes(), [Some(Outcome::Returned), None]);
    stage.run(100, 5, BOTH);
    stage.expect([Outcome::Returned; 2]);
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn a_seller_who_never_pays() {
    let mut stage = Stage::new("unpaid");
    stage.talk(Role::Buyer, ETH);
    stage.run(95, 5, [true, false]);
    assert_eq!(stage.work([true, false])[0], Some(Step::Waiting(Waiting::Omb)));
    stage.run(40, 5, [true, false]);
    assert_eq!(stage.outcomes(), [Some(Outcome::Returned), None]);
    stage.work(BOTH);
    stage.expect([Outcome::Returned, Outcome::NothingPaid]);
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn a_buyer_who_disappears_and_a_seller_who_disappears() {
    // The buyer pays and does not come back before T1. The seller still gets the payment, and the buyer the OMB.
    let mut stage = Stage::new("away");
    let token = stage.world.token;
    stage.talk(Role::Buyer, token);
    stage.run(2, 1, BOTH);
    stage.run(50, 5, [false, true]);
    assert_eq!(stage.work([false, true])[1], Some(Step::Waiting(Waiting::Ready)));
    stage.world.minutes(30 * 60);
    stage.run(30, 1, [false, true]);
    assert_eq!(stage.outcomes(), [None, Some(Outcome::Swapped)]);
    stage.run(20, 2, BOTH);
    stage.expect(SWAPPED);

    // The other way round: the seller pays and does not come back before T2. Both get back what they had.
    stage.talk(Role::Buyer, ETH);
    stage.run(20, 1, BOTH);
    stage.run(30, 5, [true, false]);
    assert_eq!(stage.work([true, false])[0], Some(Step::Waiting(Waiting::Claim)));
    stage.world.minutes(56 * 60);
    stage.run(30, 1, [true, false]);
    assert_eq!(stage.outcomes(), [Some(Outcome::Returned), None]);
    stage.run(20, 2, BOTH);
    stage.expect([Outcome::Returned; 2]);
}

// ------------------------------------------------------------------------------------- Programs that are killed

/// Somebody's program as a process of its own. Every transaction that it sends gets it killed twice with SIGKILL: once
/// before the transaction has reached the node, and once after that, when the program does not know it yet.
struct Remote {
    config: PathBuf,
    process: Arc<Mutex<Option<Child>>>,
    lines: Receiver<String>,
    kills: Arc<AtomicUsize>,
}

/// Counts how often each thing was tried, and kills the program at the first two tries.
#[derive(Clone)]
struct Killer {
    tries: Arc<Mutex<BTreeMap<String, u32>>>,
    process: Arc<Mutex<Option<Child>>>,
    kills: Arc<AtomicUsize>,
}

impl Killer {
    fn allows(&self, what: &str, done: bool) -> bool {
        let mut tries = self.tries.lock().unwrap();
        let count = tries.entry(what.into()).or_default();
        if *count != u32::from(done) {
            return true;
        }
        *count += 1;
        self.kills.fetch_add(1, Ordering::SeqCst);
        let mut process = self.process.lock().unwrap();
        process.as_mut().unwrap().kill().unwrap();
        false
    }

    fn watch(&self, relay: &Relay) {
        let name = |method: &str, parameters: &Value| {
            (method == "eth_sendRawTransaction").then(|| parameters[0].as_str().unwrap().to_owned())
        };
        let (before, after) = (self.clone(), self.clone());
        relay.allow(move |method, parameters| {
            name(method, parameters).is_none_or(|transaction| before.allows(&transaction, false))
        });
        relay.change(move |method, parameters, _| {
            name(method, parameters).is_none_or(|transaction| after.allows(&transaction, true))
        });
    }
}

impl Remote {
    fn new(stage: &World, access: &mut Access, name: &str) -> Self {
        let killer = Killer {
            tries: Arc::default(),
            process: Arc::default(),
            kills: Arc::default(),
        };
        let (process, kills) = (killer.process.clone(), killer.kills.clone());
        for relay in access.relays.iter().chain([&access.ethereum]) {
            killer.watch(relay);
        }
        let port = pass_on(stage.ombre.port, move |path, answer| {
            path != "/sendrawtransaction" || killer.allows(path, answer.is_some())
        });
        access.config["ombre"] = port.into();
        let config = stage.folder.join(format!("{name}.json"));
        std::fs::write(&config, access.config.to_string()).unwrap();
        Self {
            config,
            process,
            lines: channel().1,
            kills,
        }
    }

    fn start(&mut self) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "a_program_works_until_it_is_killed",
            "--exact",
            "--ignored",
            "--nocapture",
        ]);
        let mut child = command
            .env("PARTY", &self.config)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            output
                .lines()
                .map_while(Result::ok)
                .try_for_each(|line| sender.send(line))
        });
        self.lines = lines;
        if let Some(mut old) = self.process.lock().unwrap().replace(child) {
            old.wait().unwrap();
        }
    }

    /// Lets the program do everything that it can do at this time. Says whether its swap is over.
    fn work(&mut self, time: u64) -> bool {
        std::fs::write(self.config.with_extension("new"), time.to_string()).unwrap();
        std::fs::rename(
            self.config.with_extension("new"),
            self.config.with_extension("time"),
        )
        .unwrap();
        let mut starts = 0;
        loop {
            match self.lines.recv_timeout(Duration::from_secs(120)) {
                Ok(line) if line == format!("{time} works") => return false,
                Ok(line) if line == format!("{time} is over") => return true,
                Ok(line) if std::env::var("TRACE").is_ok() => println!("{} {line}", self.config.display()),
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    starts += 1;
                    assert!(starts < 10, "the program ends again and again");
                    self.start();
                }
                Err(RecvTimeoutError::Timeout) => panic!("the program does nothing"),
            }
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.lock().unwrap().take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

#[test]
#[ignore = "only a part of the tests below"]
fn a_program_works_until_it_is_killed() {
    let Ok(config) = std::env::var("PARTY") else {
        return;
    };
    let times = PathBuf::from(&config).with_extension("time");
    let config: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    let now = || std::fs::read_to_string(&times).unwrap().parse::<u64>().unwrap();
    let (mut party, mut last) = (Party::open(&config, now()), 0);
    loop {
        let time = now();
        if time == last {
            sleep(Duration::from_millis(5));
            continue;
        }
        println!("{time}: {:?}", party.work(time));
        last = time;
        let over = party.engine.unfinished().is_empty();
        println!("{time} {}", if over { "is over" } else { "works" });
    }
}

/// Runs both programs as processes of their own until both swaps are over, and kills them again and again. `next` gets
/// the minutes since the beginning and which swaps are over, and says after how many minutes the programs work again.
/// Gives how often each of them was killed.
fn run_and_kill(
    mut stage: Stage,
    mut next: impl FnMut(u64, [bool; 2], &mut World) -> u64,
) -> (Stage, [usize; 2]) {
    drop((stage.buyer, stage.seller));
    let [for_buyer, for_seller] = &mut stage.access;
    let mut buyer = Remote::new(&stage.world, for_buyer, "buyer");
    let mut seller = Remote::new(&stage.world, for_seller, "seller");
    let (begin, mut over) = (stage.world.time, [false, false]);
    while over != [true, true] {
        let age = (stage.world.time - begin) / MINUTE;
        assert!(age < 58 * 60, "after {age} minutes, this is over: {over:?}");
        let minutes = next(age, over, &mut stage.world);
        stage.world.minutes(minutes);
        over = [buyer.work(stage.world.time), seller.work(stage.world.time)];
    }
    let kills = [&buyer, &seller].map(|remote| remote.kills.load(Ordering::SeqCst));
    drop((buyer, seller));
    let [buyer, seller] = stage
        .access
        .each_ref()
        .map(|access| Party::open(&access.config, stage.world.time));
    (
        Stage {
            buyer,
            seller,
            ..stage
        },
        kills,
    )
}

/// No wallet of a program that was killed may go on for more than a moment.
fn nothing_is_left(folder: &Path) {
    let folder = folder.to_str().unwrap();
    let count = || {
        let processes = std::fs::read_dir("/proc").unwrap().filter_map(Result::ok);
        let lines = processes.filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok());
        lines
            .filter(|line| String::from_utf8_lossy(line).contains(folder))
            .count()
    };
    let end = Instant::now() + Duration::from_secs(20);
    while count() > 0 {
        assert!(Instant::now() < end, "{} processes are left", count());
        sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn a_kill_at_every_transaction_changes_nothing() {
    let mut stage = Stage::new("killed");
    let token = stage.world.token;
    stage.talk(Role::Buyer, token);
    let (mut stage, kills) = run_and_kill(stage, |_, _, _| 1);
    // The buyer sends approve, open, ready, and the OMB to the own wallet. The seller sends the OMB and the claim.
    assert_eq!(kills, [8, 4]);
    stage.expect(SWAPPED);
    let folder = stage.world.folder.clone();
    drop(stage);
    nothing_is_left(&folder);
}

#[test]
#[ignore = "needs anvil, the compiled contracts, ombred and ombre-wallet-rpc"]
fn when_arbitrum_stops_everything_goes_through_ethereum() {
    // When the OMB payment is out, Arbitrum makes no block any more. The buyer's confirmation and the seller's claim
    // go through Ethereum. Each of them takes a day, and the programs are killed at every step.
    let mut stage = Stage::new("stops");
    stage.talk(Role::Buyer, ETH);
    let (mut stage, kills) = run_and_kill(stage, |age, over, world| {
        // At the end it works again, because otherwise the last block would never become final.
        world.stopped = age >= 20 && !over[0];
        match age {
            ..20 => 1,
            // The claim gets in half an hour before T2, and then the buyer needs ten blocks of Ombre.
            20..80 | 3300.. => 5,
            _ => 30,
        }
    });
    // The buyer sends open and the OMB to the own wallet, and the seller sends the OMB. The confirmation and the claim
    // go to Ethereum, once into the inbox and once out of it. The confirmation has no secret, so it goes to Arbitrum,
    // too, even if that does nothing with it.
    assert_eq!(kills, [10, 6]);
    for party in [&stage.buyer, &stage.seller] {
        let nonce = json!([hex(&party.payer), "latest"]);
        let count = stage.world.ethereum.rpc.call("eth_getTransactionCount", nonce);
        assert_eq!(quantity(&count), 2, "nobody pays twice for anything");
    }
    stage.expect(SWAPPED);
}
