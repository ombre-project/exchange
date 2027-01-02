// SPDX-License-Identifier: BSD-3-Clause
//! The whole program as people use it: they start it, type commands and read what it says. Two of them swap on private
//! chains, with the same nodes as in the tests of `swap-nodes`. Here, the time is the real one.

#[path = "../../swap-nodes/tests/lab/mod.rs"]
mod lab;

use lab::evm::*;
use lab::ombre::{Ombred, nobody, program};
use lab::signers::{Algorand, Contract, Council, Proxy};
use lab::world::{copy, template};
use lab::{Relay, folder, free_port};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use swap_engine::message::{Body, Message, message_hash};
use swap_engine::{ChainProfile, Trade};
use swap_keys::{Deal, EvmAddress, Role};
use swap_nodes::{Accounts, CREATE2_PROXY};

const PROFILE: ChainProfile = ChainProfile::PRIVATE;
const PASSWORD: &str = "a good password";
/// Somebody who is not in the program.
const FRIEND: EvmAddress = [0x0f; 20];

/// The two EVM chains and Ombre. The first two make a block every second.
struct World {
    folder: PathBuf,
    arbitrum: Anvil,
    ethereum: Anvil,
    ombre: Ombred,
    /// The other source for the first chain, behind TLS.
    relay: Relay,
}

impl World {
    fn new(name: &str) -> Self {
        Self::with_ombre(name, &[])
    }

    /// A world whose Ombre node has some options more.
    fn with_ombre(name: &str, options: &[&str]) -> Self {
        let folder = folder(name);
        copy(template(), &folder);
        let more = ["--block-time", "1", "--slots-in-an-epoch", "1"];
        let arbitrum = Anvil::start_with(PROFILE.chain_id, &folder, &more);
        let inbox = PROFILE.inbox.unwrap();
        let world = Self {
            relay: Relay::with_tls(arbitrum.rpc.clone()),
            arbitrum,
            ethereum: Anvil::start_with(inbox.ethereum, &folder, &more),
            ombre: Ombred::start_with(&folder, options),
            folder,
        };
        // The contracts of others are where they are on the test networks.
        let bridge = word(&inbox.bridge);
        for (chain, contract, arguments, address) in [
            (&world.ethereum, "Arbitrum.sol/Bridge.json", "", inbox.bridge),
            (&world.ethereum, "Arbitrum.sol/Inbox.json", &bridge, inbox.inbox),
            (
                &world.ethereum,
                "Arbitrum.sol/SequencerInbox.json",
                &bridge,
                inbox.sequencer_inbox,
            ),
            (&world.arbitrum, "Tokens.sol/Token.json", "", asset("USDC")),
        ] {
            let other = hex(&chain.deploy(contract, arguments));
            let code = chain.rpc.call("eth_getCode", json!([other, "latest"]));
            chain.rpc.call("anvil_setCode", json!([hex(&address), code]));
        }
        world
    }

    /// Puts the factory on the chain, as somebody else.
    fn deploy_factory(&self) {
        let code = include_str!("../../../contracts/deploy/EscrowFactory.hex").trim();
        let data = format!("0x{}{}", word(&[0]), &code[2..]);
        let to = hex(&CREATE2_PROXY);
        self.arbitrum
            .transact(json!({"from": DEPLOYER, "to": to, "data": data}));
    }

    /// A folder for somebody's program, with settings for this world and some lines more.
    fn prepare(&self, name: &str, more: &str) -> PathBuf {
        let folder = self.folder.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let mut settings = format!(
            "ombred-port = {}\nwallet-program = {}\nmost-omb = 10\npause = 1\n{more}\n",
            self.ombre.port,
            program("ombre-wallet-rpc").display(),
        );
        if !more.contains("source = ") {
            let (first, second, ethereum) = (&self.arbitrum.rpc.url, &self.relay.url, &self.ethereum.rpc.url);
            settings += &format!("source = {first}\nsource = {second}\nethereum-source = {ethereum}\n");
        }
        std::fs::write(folder.join("settings.txt"), settings).unwrap();
        std::fs::write(folder.join("password.txt"), format!("{PASSWORD}\n")).unwrap();
        folder
    }

    /// Somebody who uses the program for the first time, and puts ETH into the accounts.
    fn newcomer(&self, name: &str, more: &str) -> Person {
        let mut person = Person::start(name, &self.prepare(name, more), &[]);
        person.waits_for("Nobody can help you without them");
        let mut line = String::new();
        while !line.starts_with("The wallet begins at block") {
            person.words += &line;
            line = person.waits_for("");
        }
        person.types("");
        let line = person.waits_for("Your wallet: 0 OMB, at ");
        person.wallet = line.rsplit(' ').next().unwrap().to_owned();
        let line = person.waits_for("account 1 (0x");
        person.account = address(line.split(['(', ')']).nth(1).unwrap());
        person.waits_for("Type help");
        self.arbitrum.give_eth(person.account, ONE_ETH);
        self.ethereum.give_eth(person.account, ONE_ETH);
        person
    }

    /// Gives somebody OMB that can be spent at once.
    fn give_omb(&self, person: &Person) {
        self.ombre.mine(5, &person.wallet);
        self.ombre.mine(70, &nobody());
    }

    /// Lets Ombre make blocks until everybody has read a line with this text.
    fn goes_on_until(&self, text: &str, people: &mut [&mut Person]) {
        self.goes_on_with(|| (), text, people);
    }

    /// The same, and something else happens after each block.
    fn goes_on_with(&self, mut after_a_block: impl FnMut(), text: &str, people: &mut [&mut Person]) {
        let end = Instant::now() + Duration::from_secs(120);
        let mut waiting: Vec<_> = people.iter_mut().collect();
        while !waiting.is_empty() {
            assert!(Instant::now() < end, "nobody reads {text:?}");
            self.ombre.mine(1, &nobody());
            after_a_block();
            waiting.retain_mut(|person| {
                let mut found = false;
                while let Some(line) = person.reads(Duration::from_millis(50)) {
                    found = found || line.contains(text);
                }
                !found
            });
        }
    }
}

fn asset(name: &str) -> EvmAddress {
    PROFILE
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .unwrap()
        .address
}

fn address(text: &str) -> EvmAddress {
    from_hex(&text.into()).try_into().unwrap()
}

/// The minute that a text like `2026-12-30 14:07 UTC` begins with, counted from some day of the past.
fn minute(text: &str) -> i64 {
    let mut numbers = text[..16]
        .split(['-', ' ', ':'])
        .map(|part| part.parse::<i64>().unwrap());
    let mut next = || numbers.next().unwrap();
    let (year, month, day, hour, minute) = (next(), next(), next(), next(), next());
    // January and February count as the end of the year before, so its last day can be 29 February.
    let (year, month) = if month < 3 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day;
    (days * 24 + hour) * 60 + minute
}

/// Somebody with the program in front of them.
struct Person {
    name: String,
    process: Child,
    keyboard: Option<ChildStdin>,
    screen: Receiver<String>,
    words: String,
    wallet: String,
    account: EvmAddress,
}

impl Person {
    fn start(name: &str, folder: &Path, more: &[&Path]) -> Self {
        Self::start_on("--regtest", name, folder, more)
    }

    fn start_on(network: &str, name: &str, folder: &Path, more: &[&Path]) -> Self {
        let certificates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swap-nodes/src/rpc/certificates");
        let mut process = Command::new(env!("CARGO_BIN_EXE_ombre-exchange"))
            .args([network, "--folder"])
            .arg(folder)
            .arg("--password-file")
            .arg(folder.join("password.txt"))
            .args(more)
            .env("SSL_CERT_FILE", certificates.join("root.pem"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sender, screen) = channel();
        let errors = sender.clone();
        let output = BufReader::new(process.stdout.take().unwrap());
        std::thread::spawn(move || {
            output
                .lines()
                .map_while(Result::ok)
                .all(|line| sender.send(line).is_ok())
        });
        let output = BufReader::new(process.stderr.take().unwrap());
        std::thread::spawn(move || {
            output
                .lines()
                .map_while(Result::ok)
                .all(|line| errors.send(line).is_ok())
        });
        Self {
            name: name.into(),
            keyboard: process.stdin.take(),
            process,
            screen,
            words: String::new(),
            wallet: String::new(),
            account: [0; 20],
        }
    }

    fn types(&mut self, line: &str) {
        println!("{}> {line}", self.name);
        writeln!(self.keyboard.as_mut().unwrap(), "{line}").unwrap();
    }

    /// The next line on the screen, if there is one soon.
    fn reads(&mut self, patience: Duration) -> Option<String> {
        let line = self.screen.recv_timeout(patience).ok()?;
        println!("{}: {line}", self.name);
        Some(line)
    }

    /// Reads until there is a line with this text.
    fn waits_for(&mut self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end {
            if let Some(line) = self
                .reads(Duration::from_millis(100))
                .filter(|line| line.contains(text))
            {
                return line;
            }
        }
        panic!("{} does not read {text:?}", self.name);
    }

    /// Types a command and yes, and waits until that is done.
    fn does(&mut self, command: &str) {
        self.types(command);
        self.waits_for("Type yes if you want that.");
        self.types("yes");
        self.waits_for(": done");
    }

    /// Waits until the program has ended, and gives the last line. It must have ended well or not.
    fn ends(&mut self, well: bool) -> String {
        let end = Instant::now() + Duration::from_secs(60);
        let mut last = String::new();
        while self.process.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the program of {} does not end", self.name);
            last = self.reads(Duration::from_millis(20)).unwrap_or(last);
        }
        while let Some(line) = self.reads(Duration::from_millis(200)) {
            last = line;
        }
        assert_eq!(self.process.wait().unwrap().success(), well);
        last
    }

    fn is_killed(&mut self) {
        println!("{} is killed", self.name);
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn two_people_swap_and_take_everything_out() {
    let world = World::new("two-people");
    let port = free_port();
    let offers =
        format!("listen = {port}\noffer = sell 1 to 5 OMB at 2.5 tUSDT\noffer = buy 1 to 2 OMB at 1 ETH");
    let mut seller = world.newcomer("seller", &offers);
    let mut buyer = world.newcomer("buyer", "");
    world.give_omb(&seller);

    // Somebody has to put the contracts on the chain, and everybody can make the test token.
    for name in ["the factory", "tUSDT"] {
        seller.types("deploy");
        seller.waits_for(&format!("This puts {name} at 0x"));
        seller.waits_for(": done");
    }
    seller.types("deploy");
    seller.waits_for("There is tUSDT already");
    buyer.types("mint 100 for 1");
    buyer.waits_for(": done");

    buyer.types("take 1 2");
    buyer.waits_for("This does not work: first ask somebody for offers.");
    buyer.types(&format!("offers 127.0.0.1:{port}"));
    buyer.waits_for("1. sell 1 to 5 OMB at 2.5 tUSDT");
    buyer.waits_for("2. buy 1 to 2 OMB at 1 ETH");
    buyer.types("take 1 6");
    buyer.waits_for("the offer is: sell 1 to 5 OMB");
    buyer.types("take 1 2");
    buyer.waits_for("You buy 2 OMB for 5 tUSDT.");
    buyer.types("no");
    buyer.waits_for("Nothing was done.");
    buyer.types("take 1 2");
    buyer.types("yes");
    seller.waits_for("swap 3 has begun: you sell 2 OMB for 5 tUSDT");
    buyer.waits_for("swap 2 has begun: you buy 2 OMB for 5 tUSDT");
    // Each side reads until when its program must run again: 4.5 hours after the payment, or 30.5.
    for (person, minutes) in [(&mut buyer, 270), (&mut seller, 1830)] {
        let line = person.waits_for("the escrow is open. This program must run until the swap is over.");
        let (_, until) = line.split_once("start it again before ").unwrap();
        let left = minute(until) - minute(&line);
        assert!((minutes - 2..=minutes).contains(&left), "{left}: {line}");
    }
    // The only account of each side is in use now.
    buyer.types(&format!("offers 127.0.0.1:{port}"));
    buyer.waits_for("There are no offers now.");
    buyer.types(&format!("withdraw 1 tUSDT from 1 to {}", hex(&FRIEND)));
    buyer.types("yes");
    buyer.waits_for("that is not finished uses this account");
    seller.types(&format!("withdraw 1 OMB to {}", buyer.wallet));
    seller.types("yes");
    seller.waits_for("a swap may need these OMB");
    world.goes_on_until(": done. ", &mut [&mut buyer, &mut seller]);
    let tokens = |who| world.arbitrum.tokens(asset("tUSDT"), who);
    assert_eq!(
        (tokens(buyer.account), tokens(seller.account)),
        (95_000_000, 5_000_000)
    );

    // Everything can leave the program.
    let friend = hex(&FRIEND);
    seller.types(&format!("withdraw 1 tUSDT from 1 to {}", hex(&seller.account)));
    seller.waits_for("this is the same account");
    seller.does(&format!("withdraw all tUSDT from 1 to {friend}"));
    assert_eq!((tokens(seller.account), tokens(FRIEND)), (0, 5_000_000));
    seller.does(&format!("withdraw all ETH from 1 to {friend}"));
    seller.does(&format!("withdraw 0.25 ETH from ethereum to {friend}"));
    let (left, sent) = (world.arbitrum.eth(seller.account), world.arbitrum.eth(FRIEND));
    assert!(
        left < ONE_ETH / 1000 && sent > ONE_ETH / 100 * 99,
        "{left} {sent}"
    );
    assert_eq!(world.ethereum.eth(FRIEND), ONE_ETH / 4);
    buyer.types(&format!("withdraw 1.5 OMB to {}", seller.wallet));
    buyer.types("yes");
    buyer.waits_for("OMB go to ");
    world.ombre.mine(11, &nobody());
    let omb = |person: &mut Person| -> f64 {
        person.types("status");
        let line = person.waits_for("Your wallet: ");
        line.split(' ').nth(2).unwrap().parse().unwrap()
    };
    assert!((0.49..0.5).contains(&omb(&mut buyer)));
    // 5 rewards of 20 OMB, without the 2 that were sold, and with 1.5 of them again
    assert!((99.49..99.5).contains(&omb(&mut seller)));

    // The secrets are for the owner alone.
    buyer.types("keys");
    buyer.types("a bad password");
    buyer.waits_for("this is not the password");
    buyer.types("keys");
    buyer.types(PASSWORD);
    let words = buyer.words.split_whitespace().next().unwrap().to_owned();
    buyer.waits_for(&words);
    let line = buyer.waits_for(" has the secret key 0x");
    let key: [u8; 32] = from_hex(&line.rsplit(' ').next().unwrap().into())
        .try_into()
        .unwrap();
    assert_eq!(Accounts::default().add(key.into()), Some(buyer.account));
    for name in ["settings.txt", "log.txt", "journal.db", "password.txt"] {
        let text = std::fs::read(world.folder.join("buyer").join(name)).unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(
            !text.contains(&words) && !text.contains(line.rsplit(' ').next().unwrap()),
            "{name}"
        );
    }

    buyer.types("swap 2");
    buyer.waits_for("swap 2, you buy 2 OMB for 5 tUSDT: done. 2 OMB are in your wallet");
    buyer.waits_for("where the OMB wait: ");
    buyer.types("exit");
    buyer.ends(true);
    // The end of the keyboard is the same as exit.
    drop(seller.keyboard.take());
    seller.ends(true);
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn a_swap_goes_on_after_kills_and_on_another_computer() {
    let world = World::new("another-computer");
    world.deploy_factory();
    let (port, stick) = (free_port(), world.folder.join("stick"));
    let settings = format!(
        "listen = {port}\nbackup = {}\noffer = buy 1 to 5 OMB at 1.5 USDC",
        stick.display()
    );
    // The disk for the backup is not there yet.
    let mut buyer = world.newcomer("buyer", &settings);
    let mut seller = world.newcomer("seller", "");
    world.give_omb(&seller);
    let amount = word(&10_000_000u128.to_be_bytes());
    let mint = [word(&buyer.account), amount];
    world.arbitrum.send(asset("USDC"), "mint(address,uint256)", &mint);
    buyer.types("status");
    buyer.waits_for("Backup: it does not work now: ");
    seller.types(&format!("offers 127.0.0.1:{port}"));
    seller.waits_for("There are no offers now.");
    std::fs::create_dir(&stick).unwrap();
    buyer.waits_for("There is a backup now: ");
    buyer.waits_for("It is on the same disk as everything else.");
    seller.types(&format!("offers 127.0.0.1:{port}"));
    seller.waits_for("1. buy 1 to 5 OMB at 1.5 USDC");

    seller.types("take 1 2");
    seller.waits_for("You sell 2 OMB for 3 USDC.");
    seller.types("yes");
    buyer.waits_for("swap 1 has begun: you buy 2 OMB for 3 USDC");
    buyer.waits_for("a transaction pays into the escrow: ");
    buyer.is_killed();
    let folder = world.folder.join("buyer");
    let mut again = Person::start("buyer", &folder, &[Path::new("--no-console")]);
    world.goes_on_until(
        "for the confirmations of the OMB payment",
        &mut [&mut again, &mut seller],
    );
    again.is_killed();

    // Now the first computer is gone. The words and the backup are enough for another one.
    let backups: Vec<_> = std::fs::read_dir(&stick)
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    let [backup] = &backups[..] else {
        panic!("{backups:?}");
    };
    let new_folder = world.prepare("new computer", &settings);
    let mut new = Person::start("buyer", &new_folder, &[Path::new("restore"), backup]);
    new.waits_for("Type the 25 words");
    new.types(&buyer.words.to_uppercase());
    new.waits_for("The backup is restored");
    world.goes_on_until("swap 1: done. ", &mut [&mut new, &mut seller]);
    assert_eq!(world.arbitrum.tokens(asset("USDC"), seller.account), 3_000_000);
    new.types("status");
    new.waits_for(&buyer.wallet);
    new.types("exit");
    new.ends(true);

    // The old program knows less than the backup, so it must not go on.
    let mut old = Person::start("old", &folder, &[]);
    assert!(old.ends(false).contains("knows more than this program"));
    let mut new = Person::start("buyer", &new_folder, &[]);
    new.types("swaps");
    new.waits_for("swap 1, you buy 2 OMB for 3 USDC: done. 2 OMB are in your wallet");
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn a_payment_that_cannot_arrive_is_not_lost() {
    let world = World::new("cannot-arrive");
    world.deploy_factory();
    let port = free_port();
    let offer = format!("listen = {port}\noffer = buy 1 to 5 OMB at 2.5 USDC");
    let mut buyer = world.newcomer("buyer", &offer);
    let mut seller = world.newcomer("seller", "");
    world.give_omb(&seller);
    let token = asset("USDC");
    let mint = [word(&buyer.account), word(&10_000_000u128.to_be_bytes())];
    world.arbitrum.send(token, "mint(address,uint256)", &mint);
    // The issuer of the token has frozen the seller's account. Nobody notices that before the payment.
    let freeze = [word(&seller.account), word(&[1])];
    world.arbitrum.send(token, "freeze(address,bool)", &freeze);
    seller.types(&format!("offers 127.0.0.1:{port}"));
    seller.waits_for("1. buy 1 to 5 OMB at 2.5 USDC");
    seller.types("take 1 2");
    seller.types("yes");
    seller.waits_for("swap 1 has begun: you sell 2 OMB for 5 USDC");
    seller.types("give-up 1");
    seller.waits_for("This does not work: ");
    let failed = "waiting before the next try, because `payout` had no effect. If this does not change, payout and \
                  give-up can help";
    world.goes_on_until(failed, &mut [&mut seller]);
    std::thread::sleep(Duration::from_secs(5)); // the claim must be final

    // The seller can give the swap up, take it up again, and name another address.
    seller.types("give-up 1");
    seller.waits_for("swap 1: given up. 5 USDC have not come out of the escrow 0x");
    seller.types("status");
    let line = seller.waits_for("account 1 (0x");
    assert!(!line.contains("in use"), "{line}");
    seller.types("resume 1");
    seller.waits_for("swap 1 goes on");
    seller.types(&format!("payout 1 to {}", hex(&FRIEND)));
    seller.waits_for("If 5 USDC are still in the escrow of swap 1, they go to 0x");
    seller.types("yes");
    seller.waits_for("swap 1: done. 5 USDC are at 0x");
    let tokens = |who| world.arbitrum.tokens(token, who);
    assert_eq!((tokens(seller.account), tokens(FRIEND)), (0, 5_000_000));
    world.goes_on_until("swap 1: done. 2 OMB are in your wallet", &mut [&mut buyer]);
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn a_swap_waits_for_the_signers_and_asks_through_a_proxy() {
    let (mut council, algorand) = (Council::new(1, 4711), Algorand::new(true));
    let list = council.list();
    let world = World::with_ombre("signers", &["--test-signer-list", &list, "--checkpoint-signer"]);
    world.deploy_factory();
    // The buyer's servers are on other computers, and only a proxy leads there. One of them wants a key.
    let proxy = Proxy::new();
    let [first, second] = [(); 2].map(|()| Relay::far_away(world.arbitrum.rpc.clone()));
    let ethereum = Relay::far_away(world.ethereum.rpc.clone());
    let servers = format!(
        "source = {}\nsource = {}\nethereum-source = {}\nalgorand-source = {} x-api-key: my-secret\nproxy = {}",
        first.url, second.url, ethereum.url, algorand.url, proxy.port,
    );
    let port = free_port();
    let offer = format!("test-signer-list = {list}\nlisten = {port}\noffer = sell 1 to 5 OMB at 2.5 USDC");
    let mut seller = world.newcomer("seller", &offer);
    let mut buyer = world.newcomer("buyer", &format!("test-signer-list = {list}\n{servers}"));
    world.give_omb(&seller);
    let mint = [word(&buyer.account), word(&10_000_000u128.to_be_bytes())];
    world.arbitrum.send(asset("USDC"), "mint(address,uint256)", &mint);

    // Nothing begins while the signers are away.
    buyer.types("status");
    buyer.waits_for(
        "Ombre's signed checkpoints: your node has none yet. With the option --no-notary, it never gets any. Without \
         them, no swap can begin",
    );
    buyer.types(&format!("offers 127.0.0.1:{port}"));
    buyer.waits_for("1. sell 1 to 5 OMB at 2.5 USDC");
    let take = |buyer: &mut Person| {
        buyer.types("take 1 2");
        buyer.waits_for("You buy 2 OMB for 5 USDC.");
        buyer.types("yes");
    };
    take(&mut buyer);
    buyer.waits_for("This does not work: the program has to wait for a signed checkpoint of Ombre.");
    // They come back. But the contract says something else than the buyer's node.
    let height = (world.ombre.height() - 6) / 5 * 5;
    council.decide(&world.ombre, height);
    let mut contract = Contract::of(&council);
    contract.last.1 = [7; 32];
    algorand.shows(&contract);
    buyer.types("status");
    let line = buyer.waits_for("Ombre's signed checkpoints: ");
    assert!(
        line.contains("does not confirm the checkpoint of your Ombre node"),
        "{line}"
    );
    take(&mut buyer);
    buyer.waits_for("This does not work: the program has to wait for a signed checkpoint of Ombre.");
    algorand.shows(&Contract::of(&council));
    std::thread::sleep(Duration::from_secs(5)); // until the program asks again
    for person in [&mut buyer, &mut seller] {
        person.types("status");
        person.waits_for(&format!(
            "Ombre's signed checkpoints: everything up to block {height} is final"
        ));
    }

    // This time it works. The seller pays, and then the signers go away before the next block. However many blocks come,
    // the buyer does not confirm the OMB.
    take(&mut buyer);
    seller.waits_for("swap 1: the OMB payment: ");
    world.goes_on_until("waiting for a signed checkpoint of Ombre", &mut [&mut buyer]);
    world.ombre.mine(40, &nobody());
    buyer.types("status");
    buyer.waits_for("That is too old: the signers are not at work, so no swap can begin");
    buyer.types("swap 1");
    buyer.waits_for("if the OMB are not final by then, the buyer takes the payment back from ");
    let both = &mut [&mut buyer, &mut seller];
    world.goes_on_with(|| council.work(&world.ombre, &algorand), ": done. ", both);
    assert_eq!(world.arbitrum.tokens(asset("USDC"), seller.account), 5_000_000);

    // Every server was asked through the proxy, by its name, and only one of them got the key.
    let asked = proxy.asked.lock().unwrap().clone();
    for url in [&first.url, &second.url, &ethereum.url, &algorand.url] {
        let port = url.rsplit(':').next().unwrap().parse().unwrap();
        assert!(asked.contains(&("example.com".into(), port)), "{url}");
    }
    let heads = algorand.asked.lock().unwrap().clone();
    assert!(heads.iter().all(|head| head.contains("x-api-key: my-secret\r\n")));
    let log = |name: &str| std::fs::read_to_string(world.folder.join(name).join("log.txt")).unwrap();
    assert!(!log("buyer").contains("my-secret"));
    // The seller has named no server for that.
    let alone = "There is no `algorand-source` in the settings.";
    assert!(log("seller").contains(alone) && !log("buyer").contains(alone));
}

#[test]
#[ignore = "needs Ombre's programs"]
fn on_the_test_network_the_program_knows_the_signers() {
    let folder = folder("testnet");
    let ombre = Ombred::start_network(&folder, &["--testnet"]);
    // Nobody answers for the other networks. That does not matter here.
    let (wallet, [a, b, c]) = (program("ombre-wallet-rpc"), [(); 3].map(|()| free_port()));
    let settings = format!(
        "ombred-port = {}\nwallet-program = {}\nmost-omb = 10\nsource = http://127.0.0.1:{a}\n\
         source = http://127.0.0.1:{b}\nalgorand-source = http://127.0.0.1:{c}\n",
        ombre.port,
        wallet.display(),
    );
    std::fs::write(folder.join("settings.txt"), settings).unwrap();
    std::fs::write(folder.join("password.txt"), PASSWORD).unwrap();
    let mut person = Person::start_on("--testnet", "somebody", &folder, &[]);
    person.waits_for("Press Enter");
    person.types("");
    person.waits_for("Ombre: your node has all 1 blocks");
    person.waits_for("Ombre's signed checkpoints: your node has none yet.");
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn a_program_that_cannot_start_says_why() {
    let world = World::new("cannot-start");
    let start = |folder: &Path, more: &[&Path]| Person::start("somebody", folder, more);
    let fails = |folder: &Path, more: &[&Path], why: &str| {
        let last = start(folder, more).ends(false);
        assert!(last.contains(why), "{why:?} is not in {last:?}");
    };

    // The first start only writes the settings. Nobody else can read them.
    let folder = world.folder.join("somebody");
    let mut first = start(&folder, &[]);
    assert!(first.ends(true).contains("settings.txt is new. Read it"));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(&folder), mode(&folder.join("settings.txt"))),
        (0o700, 0o600)
    );
    fails(&folder, &[], "ombre-wallet-rpc did not start"); // the path in there is only the usual one
    std::fs::write(folder.join("settings.txt"), "ombred-port = 1\nnonsense").unwrap();
    fails(&folder, &[], "settings.txt: line 2: this is not `name = value`");
    std::fs::remove_dir_all(&folder).unwrap();

    let folder = world.prepare("somebody", "");
    let settings = std::fs::read_to_string(folder.join("settings.txt")).unwrap();
    let change = |old: &str, new: &str| {
        let changed = settings.replace(old, new);
        assert_ne!(changed, settings);
        std::fs::write(folder.join("settings.txt"), changed).unwrap();
    };
    change(&format!("ombred-port = {}", world.ombre.port), "ombred-port = 1");
    fails(&folder, &[], "your Ombre node must run first: ");
    change(&format!("source = {}\n", world.arbitrum.rpc.url), "");
    let mut first = start(&folder, &[]);
    first.waits_for("Press Enter");
    first.types("");
    assert!(
        first
            .ends(false)
            .contains("the EVM chain needs two different sources")
    );
    std::fs::write(folder.join("settings.txt"), &settings).unwrap();

    // Now everything is right, and the wallet from before is still there.
    let mut good = start(&folder, &[]);
    good.waits_for("Type help");
    fails(&folder, &[], "another program is using ");
    good.types("exit");
    good.ends(true);
    std::fs::write(folder.join("password.txt"), "wrong").unwrap();
    fails(&folder, &[], "your wallet does not open: ");
    for password in ["\n", "--wrong"] {
        std::fs::write(folder.join("password.txt"), password).unwrap();
        fails(
            &folder,
            &[],
            "a password cannot be empty, and it cannot begin with -",
        );
    }
    let restore = Path::new("restore");
    let file = folder.join("settings.txt");
    fails(
        &folder,
        &[restore, &file],
        " is in use already. Name a new folder",
    );
    std::fs::remove_file(folder.join("journal.db")).unwrap();
    fails(&folder, &[], "journal.db is missing, but there is a wallet");

    // A backup and other words. After that, the folder can be used again.
    let stick = world.folder.join("stick");
    std::fs::create_dir(&stick).unwrap();
    let lines = format!("backup = {}", stick.display());
    let mut owner = world.newcomer("owner", &lines);
    owner.types("withdraw all ETH from ethereum to 0x0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f");
    owner.types("yes");
    owner.waits_for(": done");
    owner.types("exit");
    owner.ends(true);
    let folder = world.folder.join("owner");
    std::fs::remove_dir_all(folder.join("ombre")).unwrap();
    fails(&folder, &[], "there is no wallet in ");
    let other = world.newcomer("other", "");
    let backup = std::fs::read_dir(&stick).unwrap().next().unwrap().unwrap().path();
    assert_eq!(mode(&backup), 0o600);
    let folder = world.prepare("new", &lines);
    fails(
        &folder,
        &[restore, &folder.join("settings.txt")],
        "this is no backup of Ombre Exchange",
    );
    fails(
        &folder,
        &[restore, &folder.join("nothing")],
        "nothing: No such file",
    );
    for (words, why) in [
        ("only some words", "word list failed verification"),
        (&other.words, "entry 1 is damaged, or it belongs to other words"),
    ] {
        let mut person = start(&folder, &[restore, &backup]);
        person.waits_for("Type the 25 words");
        person.types(words);
        let last = person.ends(false);
        assert!(last.contains(why), "{last}");
    }
    let mut person = start(&folder, &[restore, &backup]);
    person.types(&owner.words);
    person.waits_for("The backup is restored, with 3 entries.");
    person.types("swaps");
    person.waits_for("errand 1, you send all ETH from account 1");
}

/// Sends a message to the other side of a connection: first its length, then its bytes.
fn send(stream: &mut TcpStream, message: &[u8]) {
    let length = (message.len() as u32).to_be_bytes();
    stream.write_all(&[&length, message].concat()).unwrap();
}

/// The next message on a connection, or `None` if the other side has ended it.
fn receive(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).ok()?;
    let mut message = vec![0; u32::from_be_bytes(length) as usize];
    stream.read_exact(&mut message).unwrap();
    Some(message)
}

/// How many entries of the journal are in a backup. Each one has its length in front.
fn records(backup: &Path) -> usize {
    let bytes = std::fs::read(backup).unwrap();
    let mut rest = &bytes[bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1..];
    let mut count = 0;
    while let Some((length, record)) = rest.split_first_chunk() {
        rest = &record[u32::from_be_bytes(*length) as usize..];
        count += 1;
    }
    count
}

/// The answer of a maker without a program to the first message of `taker`, who wants to buy 2 OMB for 2 USDC.
fn accepted(first: &[u8], taker: EvmAddress, open_by: u64) -> Message {
    let Some(Body::Take {
        trade,
        nonce,
        account,
        ..
    }) = Message::decode(first).map(|message| message.body)
    else {
        panic!("{first:?}");
    };
    assert_eq!(
        (trade.omb_amount, trade.asset_amount, account),
        (2_000_000_000, 2_000_000, taker)
    );
    let times = PROFILE.times(20).unwrap();
    let deal = Deal {
        network: PROFILE.network,
        omb_amount: trade.omb_amount,
        omb_confirmations: trade.confirmations,
        chain_id: PROFILE.chain_id,
        factory: PROFILE.factory.unwrap(),
        asset: trade.asset,
        asset_amount: trade.asset_amount,
        buyer: account,
        seller: FRIEND,
        t1_seconds: times.t1,
        t2_seconds: times.t2,
        buyer_nonce: nonce,
        seller_nonce: [1; 32],
    };
    Message {
        deal: deal.id().unwrap().to_word(),
        before: message_hash(first),
        body: Body::Accept {
            account: FRIEND,
            nonce: [1; 32],
            open_by,
        },
    }
}

#[test]
#[ignore = "needs anvil, the compiled contracts and Ombre's programs"]
fn strange_people_do_no_harm() {
    let world = World::new("strange");
    world.deploy_factory();
    let (port, stick) = (free_port(), world.folder.join("stick"));
    std::fs::create_dir(&stick).unwrap();
    let settings = format!(
        "listen = {port}\nbackup = {}\noffer = sell 1 to 5 OMB at 2.5 USDC",
        stick.display()
    );
    let mut user = world.newcomer("user", &settings);
    world.give_omb(&user);
    let amount = word(&10_000_000u128.to_be_bytes());
    let mint = [word(&user.account), amount];
    world.arbitrum.send(asset("USDC"), "mint(address,uint256)", &mint);

    // Others call. The offer is there each time, however the last call ended.
    let call = |message: &[u8]| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let offers = receive(&mut stream).unwrap();
        assert_eq!(offers.len(), 9 + 57);
        send(&mut stream, message);
        stream
    };
    let take = |trade: &Trade| Message {
        deal: [0; 32],
        before: [0; 32],
        body: Body::Take {
            trade: trade.clone(),
            role: Role::Buyer,
            account: FRIEND,
            nonce: [1; 32],
        },
    };
    let good = Trade {
        omb_amount: 2_000_000_000,
        asset: asset("USDC"),
        asset_amount: 5_000_000,
        confirmations: 20,
    };
    let cheaper = Trade {
        asset_amount: 4_999_999,
        ..good.clone()
    };
    for (message, why) in [
        (b"hello".to_vec(), "this was no answer to an offer"),
        (take(&cheaper).encode(), "you do not offer what they want"),
    ] {
        assert_eq!(receive(&mut call(&message)), None);
        user.waits_for(why);
    }
    let first = take(&good).encode();
    let mut stream = call(&first);
    let accept = Message::decode(&receive(&mut stream).unwrap()).unwrap();
    assert!(accept.before == message_hash(&first) && matches!(accept.body, Body::Accept { .. }));
    // The only account is promised now, so the list is empty for others, though perhaps not at once.
    let bytes_for_others = || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        receive(&mut stream).unwrap().len()
    };
    let end = Instant::now() + Duration::from_secs(10);
    while bytes_for_others() != 9 {
        assert!(Instant::now() < end, "the offers are still there");
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut stream, &first); // the same once more
    assert_eq!(receive(&mut stream), None);
    user.waits_for("the other program sent an unexpected message");
    let mut stream = call(&first);
    receive(&mut stream).unwrap();
    drop(stream);
    user.waits_for("the other side has ended the connection");

    // The user calls somebody. The answers come from here.
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let next = |answer: &[u8]| {
        let (mut stream, _) = listener.accept().unwrap();
        send(&mut stream, answer);
        stream
    };
    let list = |chain_id: u64, price: u128| {
        let head = [&[1][..], &chain_id.to_be_bytes(), &[2], &asset("USDC")].concat();
        let (least, most) = (1_000_000_000u64, 5_000_000_000u64);
        let numbers = [
            &price.to_be_bytes()[..],
            &least.to_be_bytes(),
            &most.to_be_bytes(),
            &20u32.to_be_bytes(),
        ];
        [head, numbers.concat()].concat()
    };
    let one_usdc = 1_000_000_000_000_000_000;
    let offers = format!("offers 127.0.0.1:{}", listener.local_addr().unwrap().port());
    for (answer, why) in [
        (
            b"hello".to_vec(),
            "the other program sends something else than offers",
        ),
        (list(1, one_usdc), "the other program uses another chain"),
    ] {
        user.types(&offers);
        let _stream = next(&answer);
        user.waits_for(why);
    }
    user.types(&offers);
    drop(next(&list(PROFILE.chain_id, one_usdc)));
    user.waits_for("1. sell 1 to 5 OMB at 1 USDC");
    user.types("take 1 2");
    user.types("yes");
    drop(next(&list(PROFILE.chain_id, 2 * one_usdc)));
    user.waits_for("this offer is not there any more");
    // Now the other side accepts, and gets the keys. The swap has begun for the user, but nothing is agreed yet.
    let backup = std::fs::read_dir(&stick).unwrap().next().unwrap().unwrap().path();
    let begins = |user: &mut Person| {
        let before = records(&backup);
        user.types("take 1 2");
        user.types("yes");
        let mut stream = next(&list(PROFILE.chain_id, one_usdc));
        let first = receive(&mut stream).unwrap();
        let accept = accepted(&first, user.account, world.arbitrum.time() + 1800);
        send(&mut stream, &accept.encode());
        let keys = receive(&mut stream).unwrap();
        // Whoever knows the keys can pay for them. So the secrets were in the backup before.
        assert_eq!(records(&backup), before + 1);
        let keys = Message::decode(&keys).unwrap();
        assert!(matches!(keys.body, Body::BuyerKeys(_)));
        stream
    };
    let gone = "This did not work, and nobody has paid anything: the other side has ended the connection.";
    let stream = begins(&mut user);
    user.types("swaps");
    user.waits_for("swap 1, you buy 2 OMB for 2 USDC: ");
    // The user has enough of it before the other side.
    user.types("cancel 1");
    user.waits_for("swap 1: you have cancelled it, and paid nothing");
    drop(stream);
    user.waits_for(gone);
    user.types("cancel 1");
    user.waits_for("it is too late to cancel this");

    // The other side goes away without a word. That ends the swap, too, and the account is free again.
    drop(begins(&mut user));
    user.waits_for(gone);
    user.types("swap 2");
    user.waits_for("swap 2, you buy 2 OMB for 2 USDC: over without a swap. You have paid nothing");

    // Somebody takes the disk with the backup away.
    let stream = begins(&mut user);
    let pocket = world.folder.join("pocket");
    std::fs::rename(&stick, &pocket).unwrap();
    user.waits_for("There is no backup now, so no new swap can begin: ");
    user.waits_for("swap 3 ends without any payment, because there is no backup");
    drop(stream);
    user.waits_for(gone);
    user.types("take 1 2");
    user.types("yes");
    user.waits_for("there is no backup now, so no new swap can begin");
    assert_eq!(bytes_for_others(), 9);
    std::fs::rename(&pocket, &stick).unwrap();
    user.waits_for("There is a backup now: ");
    user.types("swap 1");
    user.waits_for("swap 1, you buy 2 OMB for 2 USDC: over without a swap. You have paid nothing");
    user.types("exit");
    user.ends(true);
}
