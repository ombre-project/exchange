// SPDX-License-Identifier: BSD-3-Clause
//! The Ombre side with real programs: ombred on a private network, and ombre-wallet-rpc.

mod lab;
use lab::ombre::*;
use lab::world::{copy, template};
use lab::*;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;

/// The keys of both sides for one swap, and their joint address.
struct Joint {
    shares: [SpendShare; 2],
    keys: JointAccount,
    address: String,
    from_height: u64,
}

impl Joint {
    fn new(node: &Ombred) -> Self {
        let shares = [(); 2].map(|()| SpendShare::generate().unwrap());
        let views = [(); 2].map(|()| ViewShare::generate().unwrap());
        let keys = JointAccount::new([&shares[0].public(), &shares[1].public()], [&views[0], &views[1]]);
        let keys = keys.unwrap();
        Self {
            address: keys.address(Network::Regtest),
            shares,
            keys,
            from_height: node.height() - 1,
        }
    }

    fn watch(&self) -> Watch<'_> {
        Watch {
            joint: &self.keys,
            address: &self.address,
            from_height: self.from_height,
        }
    }

    fn collect(&self, nodes: &mut OmbreNodes, to: &str) -> Result<Option<Word>, NoAnswer> {
        let key = self.keys.spend_key(&self.shares[0], &self.shares[1]).unwrap();
        nodes.collect(&self.watch(), &key, to)
    }
}

/// A node with some blocks, a seller who has OMB, a buyer who has none, and a joint address.
struct Bench {
    node: Ombred,
    seller: OmbreNodes,
    buyer: OmbreNodes,
    joint: Joint,
    address: String,
}

impl Bench {
    fn new(name: &str) -> Self {
        let folder = folder(name);
        copy(template(), &folder);
        let node = Ombred::start(&folder);
        let joint = Joint::new(&node);
        Self {
            seller: node.user("seller"),
            buyer: node.user("buyer"),
            address: joint.address.clone(),
            joint,
            node,
        }
    }

    fn mine(&self, count: u64) {
        self.node.mine(count, &nobody());
    }

    /// The seller pays this to an address.
    fn pay(&mut self, address: &str, amount: u64) {
        let payment = self.seller.make_payment(address, amount).unwrap();
        assert_eq!(self.seller.send_payment(&payment), Ok(Sending::Sent));
    }

    /// What one of the two sees at the joint address: the amounts, and how many blocks follow.
    fn incoming(&mut self, of_seller: bool) -> Result<Vec<Incoming>, NoAnswer> {
        let nodes = if of_seller {
            &mut self.seller
        } else {
            &mut self.buyer
        };
        nodes.incoming(&self.joint.watch())
    }

    fn collect(&mut self, to: &str) -> Result<Option<Word>, NoAnswer> {
        self.joint.collect(&mut self.buyer, to)
    }

    /// Ends the program of the seller or of the buyer, and starts it again.
    fn restart(&mut self, of_seller: bool) {
        // The old one ends first, as after a restart of the computer.
        let (old, name) = if of_seller {
            (&mut self.seller, "seller")
        } else {
            (&mut self.buyer, "buyer")
        };
        let placeholder = self.node.settings("nobody");
        drop(std::mem::replace(old, OmbreNodes::start(placeholder).unwrap()));
        *old = self.node.user(name);
    }
}

fn omb(amount: u64, blocks_after: Option<u32>) -> Incoming {
    Incoming {
        amount,
        unlock_time: 0,
        coinbase: false,
        blocks_after,
    }
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn omb_go_to_a_joint_address_and_on_to_a_wallet() {
    let mut bench = Bench::new("joint");
    let node = bench.buyer.node().unwrap();
    assert_eq!(
        (node.nettype.as_str(), node.genesis),
        ("fakechain", Network::Regtest.genesis())
    );
    assert_eq!((node.height, node.synchronized), (bench.node.height(), true));
    let before = bench.seller.balance().unwrap();
    assert!(before > 100 * OMB);
    assert_eq!(bench.buyer.balance(), Ok(0));

    // Making a payment changes nothing for anybody.
    assert_eq!(bench.incoming(false), Ok(vec![]));
    let payment = bench.seller.make_payment(&bench.address, 7 * OMB).unwrap();
    assert_eq!(bench.incoming(false), Ok(vec![]));
    assert_eq!(bench.seller.balance(), Ok(before));
    // After a restart, the same payment goes out, and it can be sent as often as anybody likes.
    bench.restart(true);
    for _ in 0..3 {
        assert_eq!(bench.seller.send_payment(&payment), Ok(Sending::Sent));
        assert_eq!(bench.incoming(false), Ok(vec![omb(7 * OMB, None)]));
        assert_eq!(bench.incoming(true), Ok(vec![omb(7 * OMB, None)]));
    }
    bench.mine(1);
    assert_eq!(bench.incoming(false), Ok(vec![omb(7 * OMB, Some(0))]));
    assert_eq!(bench.seller.send_payment(&payment), Ok(Sending::Sent));
    assert!(bench.seller.balance().unwrap() < before - 7 * OMB);
    bench.mine(3);
    bench.restart(false);
    assert_eq!(bench.incoming(false), Ok(vec![omb(7 * OMB, Some(3))]));

    // The buyer gets the other half of the key. Ombre lets nobody spend an output before it is ten blocks old.
    let to = bench.buyer.new_address().unwrap();
    assert_eq!(bench.collect(&to), Ok(None));
    assert_eq!(bench.incoming(false), Ok(vec![omb(7 * OMB, Some(3))]));
    bench.mine(6);
    assert_eq!(bench.collect(&to), Ok(None), "this sends them on");
    assert_eq!(bench.collect(&to), Ok(None));
    assert_eq!(
        bench.incoming(false),
        Ok(vec![omb(7 * OMB, Some(9))]),
        "spent, but still there"
    );
    bench.mine(1);
    bench.restart(false);
    bench.mine(9);
    assert_eq!(bench.collect(&to), Ok(None), "only nine blocks follow");
    bench.mine(1);
    let txid = bench.collect(&to).unwrap().expect("now it is certain");
    assert_eq!(bench.collect(&to), Ok(Some(txid)));
    // The wallet without the spend key cannot see that something was spent. The engine still needs to see it.
    bench.restart(false);
    assert_eq!(bench.incoming(false), Ok(vec![omb(7 * OMB, Some(20))]));
    let got = bench.buyer.balance().unwrap();
    assert!((7 * OMB - OMB / 5..7 * OMB).contains(&got), "{got}");
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn undone_blocks_are_noticed() {
    let mut bench = Bench::new("undone");
    let payment = bench.seller.make_payment(&bench.address, OMB).unwrap();
    bench.seller.send_payment(&payment).unwrap();
    bench.mine(5);
    assert_eq!(bench.incoming(false), Ok(vec![omb(OMB, Some(4))]));
    // As long as the node has no new blocks, the wallet still shows the old ones. That is no answer.
    bench.node.undo(5);
    let error = bench.incoming(false).unwrap_err();
    assert!(error.0.contains("other blocks than the node"), "{error}");
    // The payment went back into the pool, and so it gets into the first new block.
    for after in 0..5 {
        bench.mine(1);
        assert_eq!(bench.incoming(false), Ok(vec![omb(OMB, Some(after))]));
    }
    // Now it is lost altogether, and the seller sends it again.
    bench.node.undo(5);
    bench.node.forget();
    bench.mine(6);
    assert_eq!(bench.incoming(false), Ok(vec![]));
    assert_eq!(bench.seller.send_payment(&payment), Ok(Sending::Sent));
    assert_eq!(bench.incoming(false), Ok(vec![omb(OMB, None)]));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn after_undone_blocks_the_omb_are_collected_again() {
    let mut bench = Bench::new("again");
    let payment = bench.seller.make_payment(&bench.address, 7 * OMB).unwrap();
    let to = bench.buyer.new_address().unwrap();
    // The payment gets into a block and is sent on. Then Ombre undoes both, and the payment gets into another block, at
    // another place among all outputs. The third time, the buyer's program is another one, too.
    for restart in [false, false, true] {
        if restart {
            bench.restart(false);
        }
        assert_eq!(bench.seller.send_payment(&payment), Ok(Sending::Sent));
        bench.mine(10);
        assert_eq!(bench.collect(&to), Ok(None));
        bench.mine(2);
        let got = bench.buyer.balance().unwrap();
        bench.mine(10);
        assert!(bench.buyer.balance().unwrap() > got + 6 * OMB);
        assert!(bench.collect(&to).unwrap().is_some());
        bench.node.undo(22);
        bench.node.forget();
        bench.mine(3);
        assert_eq!(bench.incoming(false), Ok(vec![]));
    }
    // With so few outputs, a wallet that finds its old ring can still hit the right output by chance.
    let log = std::fs::read_to_string(bench.node.folder.join("buyer/joint/wallet.log")).unwrap();
    assert!(!log.contains("Known ring"), "{log}");
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_payment_whose_coins_are_spent_elsewhere_is_impossible() {
    // The seller's wallet has only one coin.
    let mut bench = Bench::new("elsewhere");
    let main = bench.buyer.address().unwrap();
    let gift = bench.seller.make_payment(&main, 5 * OMB).unwrap();
    bench.seller.send_payment(&gift).unwrap();
    bench.mine(10);
    let watch_only = bench.address.clone();
    let payment = bench.buyer.make_payment(&watch_only, 2 * OMB).unwrap();
    let other = bench.buyer.make_payment(&main, OMB).unwrap();
    assert_eq!(bench.buyer.send_payment(&other), Ok(Sending::Sent));
    let error = bench.buyer.send_payment(&payment).unwrap_err();
    assert!(error.0.contains("spent in another transaction"), "{error}");
    bench.mine(1);
    assert!(bench.buyer.send_payment(&payment).is_err());
    bench.mine(9);
    assert!(
        bench.buyer.send_payment(&payment).is_err(),
        "somebody could still undo the other one"
    );
    bench.mine(1);
    assert_eq!(bench.buyer.send_payment(&payment), Ok(Sending::Impossible));
    assert_eq!(bench.buyer.send_payment(&other), Ok(Sending::Sent));
    // If the other one is undone, everything is open again.
    bench.node.undo(11);
    bench.node.forget();
    bench.mine(12);
    assert_eq!(bench.buyer.send_payment(&payment), Ok(Sending::Sent));
    bench.mine(1);
    assert_eq!(bench.incoming(false), Ok(vec![omb(2 * OMB, Some(0))]));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn strange_payments_are_seen_as_what_they_are() {
    let mut bench = Bench::new("strange");
    // Newly mined OMB, which nobody can spend for 60 blocks.
    let height = bench.node.height();
    bench.node.mine(1, &bench.address);
    let mined = bench.incoming(false).unwrap();
    assert_eq!(
        (mined.len(), mined[0].coinbase, mined[0].unlock_time),
        (1, true, height + 60)
    );
    // Several payments, one of them with a very small amount.
    for amount in [3 * OMB, 2 * OMB, OMB / 1000] {
        let payment = bench.seller.make_payment(&bench.address, amount).unwrap();
        bench.seller.send_payment(&payment).unwrap();
        bench.mine(10);
    }
    let mut amounts: Vec<_> = bench
        .incoming(false)
        .unwrap()
        .iter()
        .map(|i| (i.amount, i.coinbase))
        .collect();
    amounts.sort_unstable();
    let expected = [
        (OMB / 1000, false),
        (2 * OMB, false),
        (3 * OMB, false),
        (mined[0].amount, true),
    ];
    assert_eq!(amounts, expected);

    // The buyer gets everything, in as many steps as it takes.
    let to = bench.buyer.new_address().unwrap();
    let mut blocks = 0;
    // The program looks twice at each block, because what it has just sent is not certain yet.
    while (0..2).all(|_| bench.collect(&to).unwrap().is_none()) {
        bench.mine(1);
        blocks += 1;
        assert!(blocks < 60);
    }
    assert!(blocks >= 40, "the newly mined OMB must be among them: {blocks}");
    let everything = 5 * OMB + mined[0].amount;
    let got = bench.buyer.balance().unwrap();
    assert!((everything - OMB / 5..everything).contains(&got), "{got}");
    // What somebody sends there later is not worth another transaction. It does not keep the swap open.
    let payment = bench.seller.make_payment(&bench.address, OMB / 1000).unwrap();
    bench.seller.send_payment(&payment).unwrap();
    bench.mine(11);
    assert!(bench.collect(&to).unwrap().is_some());
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_proof_shows_omb_that_are_not_spent() {
    let mut bench = Bench::new("proof");
    let proof = bench.seller.prove_reserve(100 * OMB, "a swap").unwrap();
    let shown = bench.buyer.check_reserve(&proof, "a swap").unwrap();
    assert!((100 * OMB..125 * OMB).contains(&shown), "{shown}");
    assert_eq!(bench.buyer.check_reserve(&proof, "another swap"), Ok(0));
    let changed = |change: fn(&mut Reserve)| {
        let mut proof = proof.clone();
        change(&mut proof);
        proof
    };
    let own = bench.buyer.address().unwrap();
    let sub = bench.seller.new_address().unwrap();
    for (what, wrong) in [
        (
            "another address",
            Reserve {
                address: own,
                ..proof.clone()
            },
        ),
        (
            "a subaddress",
            Reserve {
                address: sub,
                ..proof.clone()
            },
        ),
        ("no address", changed(|proof| proof.address = "x".into())),
        ("no proof", changed(|proof| proof.proof.clear())),
        ("half a proof", changed(|proof| proof.proof.truncate(200))),
        (
            "another digit",
            changed(|proof| {
                let last = proof.proof.pop().unwrap();
                proof.proof.push(if last == '1' { '2' } else { '1' });
            }),
        ),
    ] {
        assert_eq!(bench.buyer.check_reserve(&wrong, "a swap"), Ok(0), "{what}");
    }
    // Nobody can prove more than the own wallet has.
    assert!(bench.seller.prove_reserve(1_000_000 * OMB, "a swap").is_err());
    assert!(bench.buyer.prove_reserve(1, "a swap").is_err());
    // Then the seller spends everything.
    let all = bench.seller.balance().unwrap();
    let payment = bench.seller.make_payment(&bench.address, all).unwrap();
    bench.seller.send_payment(&payment).unwrap();
    bench.mine(1);
    assert_eq!(bench.buyer.check_reserve(&proof, "a swap"), Ok(0));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_damaged_wallet_for_a_joint_address_is_made_again() {
    let mut bench = Bench::new("damaged");
    bench.pay(&bench.address.clone(), OMB);
    bench.mine(11);
    let to = bench.buyer.new_address().unwrap();
    assert_eq!(bench.incoming(false), Ok(vec![omb(OMB, Some(10))]));
    assert_eq!(bench.collect(&to), Ok(None));
    let files: PathBuf = bench.node.folder.join("buyer/joint/wallets");
    for (part, damage) in [("", "nonsense"), (".keys", "nonsense"), (".keys", "")] {
        bench.restart(false);
        for kind in ["watch", "full"] {
            std::fs::write(files.join(format!("{kind}-{}{part}", bench.address)), damage).unwrap();
        }
        let seen = bench.incoming(false);
        assert_eq!(seen.unwrap()[0].amount, OMB, "{part} with {damage:?}");
        bench.mine(1);
        assert!(bench.collect(&to).is_ok());
    }
    bench.mine(11);
    assert!(bench.collect(&to).unwrap().is_some());
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn two_swaps_do_not_mix() {
    // One program watches two joint addresses, and later collects from both.
    let mut bench = Bench::new("two");
    let other = Joint::new(&bench.node);
    bench.pay(&bench.address.clone(), 3 * OMB);
    bench.mine(10);
    bench.pay(&other.address, 4 * OMB);
    for _ in 0..2 {
        assert_eq!(bench.incoming(false), Ok(vec![omb(3 * OMB, Some(9))]));
        assert_eq!(bench.buyer.incoming(&other.watch()), Ok(vec![omb(4 * OMB, None)]));
    }
    let to = bench.buyer.new_address().unwrap();
    assert_eq!(bench.collect(&to), Ok(None));
    assert_eq!(
        other.collect(&mut bench.buyer, &to),
        Ok(None),
        "it is in no block yet"
    );
    bench.mine(10);
    assert_eq!(
        bench.buyer.incoming(&other.watch()),
        Ok(vec![omb(4 * OMB, Some(9))])
    );
    assert_eq!(other.collect(&mut bench.buyer, &to), Ok(None));
    assert_eq!(bench.incoming(false), Ok(vec![omb(3 * OMB, Some(19))]));
    bench.mine(11);
    let first = bench.collect(&to).unwrap().unwrap();
    let second = other.collect(&mut bench.buyer, &to).unwrap().unwrap();
    assert_ne!(first, second);
    let got = bench.buyer.balance().unwrap();
    assert!((7 * OMB - OMB / 5..7 * OMB).contains(&got), "{got}");
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn only_what_the_node_says_about_itself_counts() {
    let folder = folder("says");
    let node = Ombred::start(&folder);
    let change: Arc<Mutex<[&str; 2]>> = Arc::new(Mutex::new([""; 2]));
    let (wanted, count) = (change.clone(), Arc::new(AtomicUsize::new(0)));
    let changed = count.clone();
    let port = pass_on(node.port, move |_, answer| {
        if let Some(answer) = answer {
            let ([old, new], text) = (
                *wanted.lock().unwrap(),
                String::from_utf8_lossy(answer).into_owned(),
            );
            if !old.is_empty() && text.contains(old) {
                changed.fetch_add(1, Ordering::SeqCst);
                *answer = text.replacen(old, new, 1).into();
            }
        }
        true
    });
    let settings = OmbreSettings {
        node_port: port,
        ..node.settings("user")
    };
    let mut nodes = OmbreNodes::start(settings).unwrap();
    let truth = nodes.node().unwrap();
    let genesis = Network::Regtest.genesis();
    assert_eq!(
        (truth.height, truth.synchronized, truth.genesis),
        (1, true, genesis)
    );
    let mut says = |old: &'static str, new: &'static str| {
        *change.lock().unwrap() = [old, new];
        let node = nodes.node();
        assert_eq!(count.swap(0, Ordering::SeqCst), 1, "{old}");
        node.map_err(|error| error.0)
    };
    let not_all = says("\"synchronized\": true", "\"synchronized\": false").unwrap();
    assert!(!not_all.synchronized);
    let other = says("\"nettype\": \"fakechain\"", "\"nettype\": \"mainnet\"").unwrap();
    assert_eq!(other.nettype, "mainnet");
    let height = says("\"height\": 1,", "\"height\": 77,").unwrap();
    assert_eq!(height.height, 77);
    // A node that has not finished can ask a stranger's node instead.
    for (old, new, error) in [
        ("\"untrusted\": false", "\"untrusted\": true", "another node"),
        (
            "\"was_bootstrap_ever_used\": false",
            "\"was_bootstrap_ever_used\": true",
            "another node",
        ),
        ("\"height\": 1,", "\"height\": -1,", "no number `height`"),
        (
            "\"nettype\": \"fakechain\"",
            "\"nettype\": 5",
            "no text `nettype`",
        ),
        ("\"block_header\"", "\"header\"", "no text `hash`"),
        ("\"result\"", "\"results\"", "without a result"),
        ("{", "[", "no JSON"),
    ] {
        let said = says(old, new).unwrap_err();
        assert!(said.contains(error), "{new}: {said}");
    }
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn nobody_else_can_use_the_wallets() {
    let folder = folder("private");
    let node = Ombred::start(&folder);
    let nodes = OmbreNodes::start(node.settings("user")).unwrap();
    // Everybody on this computer can see the command lines. That is how they find the ports, but not the login.
    let own = folder.join("user");
    let processes = std::fs::read_dir("/proc").unwrap().filter_map(Result::ok);
    let lines = processes.filter_map(|process| std::fs::read(process.path().join("cmdline")).ok());
    let lines = lines.map(|line| String::from_utf8(line).unwrap());
    let lines: Vec<String> = lines
        .filter(|line| line.contains(own.to_str().unwrap()))
        .collect();
    let mut ports = Vec::new();
    for line in &lines {
        assert!(!line.contains("login"), "{line}");
        let words: Vec<&str> = line.split('\0').collect();
        let after = |name: &str| words[words.iter().position(|word| *word == name).unwrap() + 1];
        assert_eq!(after("--rpc-bind-ip"), "127.0.0.1");
        ports.push(after("--rpc-bind-port").parse::<u16>().unwrap());
    }
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 2, "{lines:?}");
    for port in ports {
        let error = Rpc::new(port, "/json_rpc").try_call("get_version", serde_json::json!({}));
        assert!(error.is_err(), "{port}: {error:?}");
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .build();
        let answer = ureq::Agent::from(agent)
            .post(format!("http://127.0.0.1:{port}/json_rpc"))
            .send("{}");
        assert_eq!(answer.unwrap().status(), 401);
    }
    for folder in ["", "own", "own/wallets", "joint", "joint/wallets"] {
        let mode = std::fs::metadata(own.join(folder)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{folder}");
    }
    drop(nodes);
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_node_can_ask_for_a_login() {
    let folder = folder("login");
    let node = Ombred::start_with(&folder, &["--rpc-login", "somebody:a password"]);
    let settings = |user: &str, password: &str| OmbreSettings {
        node_login: Some(Login {
            user: user.into(),
            password: password.to_owned().into(),
        }),
        ..node.settings("user")
    };
    let mut nodes = OmbreNodes::start(settings("somebody", "a password")).unwrap();
    nodes.create_wallet("wallet", "").unwrap();
    assert_eq!(nodes.node().unwrap().height, 1);
    assert_eq!(nodes.balance(), Ok(0), "the wallet must know the login, too");
    drop(nodes);
    let mut nodes = OmbreNodes::start(settings("somebody", "another password")).unwrap();
    let error = nodes.node().unwrap_err();
    assert!(error.0.contains("401"), "{error}");
    drop(nodes);
    let mut nodes = OmbreNodes::start(node.settings("user")).unwrap();
    assert!(nodes.node().unwrap_err().0.contains("401"));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn what_cannot_work_is_reported() {
    let folder = folder("reports");
    let node = Ombred::start(&folder);
    let error = |settings: OmbreSettings| OmbreNodes::start(settings).err().unwrap().0;
    let missing = OmbreSettings {
        wallet_program: folder.join("missing"),
        ..node.settings("a")
    };
    let text = error(missing);
    assert!(
        text.contains("did not start") && text.contains("not found"),
        "{text}"
    );
    let port = free_port();
    let _taken = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let text = error(OmbreSettings {
        ports: port..=port,
        ..node.settings("b")
    });
    assert!(text.contains("no free port"), "{text}");
    std::fs::write(folder.join("file"), "").unwrap();
    assert!(!error(node.settings("file")).is_empty());

    // Without a wallet and without a node, there are only errors.
    let mut nodes = OmbreNodes::start(OmbreSettings {
        node_port: free_port(),
        ..node.settings("c")
    })
    .unwrap();
    assert!(nodes.node().is_err());
    assert!(nodes.balance().unwrap_err().0.contains("No wallet file"));
    assert!(nodes.open_wallet("wallet", "").is_err());
    nodes.create_wallet("wallet", "right").unwrap();
    assert!(
        nodes
            .create_wallet("wallet", "right")
            .unwrap_err()
            .0
            .contains("exists")
    );
    assert!(nodes.balance().is_err());
    drop(nodes);
    let mut nodes = OmbreNodes::start(node.settings("c")).unwrap();
    assert!(
        nodes
            .open_wallet("wallet", "wrong")
            .unwrap_err()
            .0
            .contains("password")
    );
    nodes.open_wallet("wallet", "right").unwrap();
    assert_eq!(nodes.balance(), Ok(0));
}
