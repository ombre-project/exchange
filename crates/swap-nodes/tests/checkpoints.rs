// SPDX-License-Identifier: BSD-3-Clause
//! Ombre's signed checkpoints with a real ombred. The signers and their contract on Algorand are stand-ins.

mod lab;
use lab::ombre::*;
use lab::signers::*;
use lab::world::{copy, template};
use lab::*;

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swap_engine::*;
use swap_nodes::*;

/// After an answer that does not help, the program asks nobody again before this time is over.
const PAUSE: Duration = Duration::from_secs(5);

/// A node that knows these signers, on a chain that has some blocks already.
fn node(name: &str, council: &Council) -> Ombred {
    let folder = folder(name);
    copy(template(), &folder);
    let list = council.list();
    Ombred::start_with(&folder, &["--test-signer-list", &list, "--checkpoint-signer"])
}

/// Somebody who knows the same signers, and asks this node of Algorand.
fn user(node: &Ombred, council: &Council, algorand: &Algorand) -> OmbreSettings {
    OmbreSettings {
        signers: vec![council.list()],
        algorand: vec![algorand.url.clone()],
        ..node.settings("user")
    }
}

/// Something between a node and a program that changes the answers of the node.
struct Liar {
    port: u16,
    lie: Arc<Mutex<(String, String)>>,
    /// Whether an answer was changed since the last question about that.
    done: Arc<AtomicBool>,
}

impl Liar {
    fn new(node: &Ombred) -> Self {
        let (lie, done) = (
            Arc::new(Mutex::new((String::new(), String::new()))),
            Arc::default(),
        );
        let (wanted, changed): (_, Arc<AtomicBool>) = (lie.clone(), Arc::clone(&done));
        let port = pass_on(node.port, move |_, answer| {
            if let Some(answer) = answer {
                let (old, new) = &*wanted.lock().unwrap();
                let text = String::from_utf8_lossy(answer).into_owned();
                if text.contains(old) {
                    changed.store(true, Ordering::SeqCst);
                    *answer = text.replace(old, new).into();
                }
            }
            true
        });
        Self { port, lie, done }
    }

    fn settings(&self, settings: OmbreSettings) -> OmbreSettings {
        OmbreSettings {
            node_port: self.port,
            ..settings
        }
    }

    /// From now on, it says something new wherever this old text comes up.
    fn says(&self, old: &str, new: &str) {
        *self.lie.lock().unwrap() = (old.into(), new.into());
    }

    fn has_lied(&self) -> bool {
        self.done.swap(false, Ordering::SeqCst)
    }
}

fn error(nodes: &mut OmbreNodes) -> String {
    let error = nodes.fixed().unwrap_err().0;
    assert_eq!(nodes.problems().last(), Some(&error));
    let error = error.strip_prefix("Ombre's signed checkpoints: ");
    error.expect("what does not work").to_owned()
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_block_is_final_when_the_signers_and_the_contract_say_so() {
    let mut council = Council::new(1, 4711);
    let node = node("final", &council);
    let algorand = Algorand::new(false);
    algorand.shows(&Contract::of(&council));
    let mut nodes = OmbreNodes::start(user(&node, &council, &algorand)).unwrap();
    assert_eq!(nodes.node().unwrap().height, node.height());
    assert!(error(&mut nodes).starts_with("your node has none yet."));
    assert!(algorand.asked.lock().unwrap().is_empty());

    for height in [50, 55] {
        council.decide(&node, height);
        algorand.shows(&Contract::of(&council));
        for _ in 0..3 {
            assert_eq!(nodes.fixed(), Ok(Some(height)));
        }
    }
    assert_eq!(algorand.asked.lock().unwrap().len(), 2, "one question for each");
    assert!(nodes.node().is_ok() && nodes.problems().is_empty());

    // The signers have just decided on the next block, and the node does not know it yet.
    let mut contract = Contract::of(&council);
    (contract.last, contract.before) = ((60, hash_at(&node, 60)), contract.last);
    algorand.shows(&contract);
    let mut again = OmbreNodes::start(user(&node, &council, &algorand)).unwrap();
    assert_eq!(again.fixed(), Ok(Some(55)));
    // One decision later, the node is cut off from all others.
    (contract.last, contract.before) = ((65, hash_at(&node, 65)), contract.last);
    algorand.shows(&contract);
    assert_eq!(nodes.fixed(), Ok(Some(55)), "what is final stays final");
    let mut again = OmbreNodes::start(user(&node, &council, &algorand)).unwrap();
    assert!(error(&mut again).contains("at block 55. It names block 65 and before that block 60"));
    council.decide(&node, 60);
    council.decide(&node, 65);
    std::thread::sleep(PAUSE);
    assert_eq!(again.fixed(), Ok(Some(65)));

    // Without a server for Algorand, the signatures are enough.
    algorand.says("503 Service Unavailable", "");
    let settings = user(&node, &council, &algorand);
    let mut alone = OmbreNodes::start(OmbreSettings {
        algorand: Vec::new(),
        ..settings
    })
    .unwrap();
    assert_eq!(alone.fixed(), Ok(Some(65)));
    // On a network without signers, nobody asks for anything.
    let mut nobody = OmbreNodes::start(node.settings("nobody")).unwrap();
    assert_eq!(nobody.fixed(), Ok(None));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_node_cannot_make_anything_final_by_itself() {
    // Something between the node and the program changes the answers of the node.
    let mut council = Council::new(1, 4711);
    let node = node("by-itself", &council);
    council.decide(&node, 50);
    let algorand = Algorand::new(false);
    algorand.shows(&Contract::of(&council));
    let liar = Liar::new(&node);
    let mut nodes = OmbreNodes::start(liar.settings(user(&node, &council, &algorand))).unwrap();
    let mut says = |old: &str, new: &str| {
        liar.says(old, new);
        let fixed = nodes.fixed().map_err(|error| error.0);
        assert!(liar.has_lied(), "{old}");
        fixed
    };
    assert_eq!(says("", ""), Ok(Some(50)));
    let (hash, other) = (digits(&hash_at(&node, 50)), digits(&hash_at(&node, 51)));
    let differs = "your node says different things about the last one";
    for (old, new, expected) in [
        // Another block, first beside the signatures, and then in what they are for
        (
            format!("\"checkpoint_hash\": \"{hash}\""),
            format!("\"checkpoint_hash\": \"{other}\""),
            differs,
        ),
        (
            hash.clone(),
            other,
            "too few signatures count for the checkpoint at block 50: 0",
        ),
        (
            "\"checkpoint_height\": 50".into(),
            "\"checkpoint_height\": 60".into(),
            differs,
        ),
        ("\"height\": 50,".into(), "\"height\": 60,".into(), differs),
        (
            "\"untrusted\": false".into(),
            "\"untrusted\": true".into(),
            "none yet",
        ),
        ("\"record\": \"4f".into(), "\"record\": \"5f".into(), "damaged"),
        ("\"record\": \"4f".into(), "\"record\": \"xf".into(), "none yet"),
        ("\"record\"".into(), "\"records\"".into(), "no text `record`"),
    ] {
        let error = says(&old, &new).unwrap_err();
        assert!(error.contains(expected), "{new}: {error}");
    }
    // A signer without a bond counts, whatever the node says.
    assert_eq!(says("\"counts\": true", "\"counts\": false"), Ok(Some(50)));
    assert_eq!(says("\"signers\"", "\"others\""), Ok(Some(50)));

    // The node knows a chain with more work, and does not follow it. The signers have decided which one counts, so nobody
    // can hold back the swaps with that.
    liar.says("\"refused_height\": 0", "\"refused_height\": 712");
    assert_eq!(nodes.node().unwrap().height, node.height());
    assert!(liar.has_lied());
    assert_eq!(nodes.fixed(), Ok(Some(50)));
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn a_signer_with_a_bond_counts_while_the_node_says_so() {
    // The seller becomes signer 4, and shows that he has 60 OMB in outputs that are old enough.
    let folder = folder("bond");
    copy(template(), &folder);
    let mut council = Council::new(1, 4711);
    {
        let node = Ombred::start(&folder);
        let message = format!("ombre-signer-bond:1:fakechain:1:{}", digits(&public(4)));
        let bond = node.user("seller").prove_reserve(60 * OMB, &message).unwrap();
        council.bond = Some((60, bond.address, bond.proof));
        node.mine(620, &nobody());
    }
    let list = council.list();
    let node = Ombred::start_with(&folder, &["--test-signer-list", &list, "--checkpoint-signer"]);
    let algorand = Algorand::new(false);
    let liar = Liar::new(&node);
    let mut nodes = OmbreNodes::start(liar.settings(user(&node, &council, &algorand))).unwrap();
    let last = |node: &Ombred| (node.height() - 1) / 5 * 5;

    // Two signers without a bond and this one are enough.
    council.vote(&node, last(&node));
    algorand.shows(&Contract::of(&council));
    assert_eq!(council.submit(&node, &[0, 1]), "pending");
    assert!(error(&mut nodes).starts_with("your node has none yet."));
    assert_eq!(council.submit(&node, &[0, 1, 4]), "final");
    let height = council.last.0;
    // The node says that his signature does not count, or it does not say anything about him.
    let me = digits(&public(4));
    let signer = |counts: bool| format!("\"counts\": {counts},\r\n      \"exempt\": false");
    for (old, new) in [
        (signer(true), signer(false)),
        (
            format!("\"key\": \"{me}\""),
            format!("\"key\": \"{}\"", me.replace('a', "b")),
        ),
        ("\"signers\"".into(), "\"others\"".into()),
    ] {
        liar.says(&old, &new);
        let few = format!("too few signatures count for the checkpoint at block {height}: 2, and 2 of them");
        let found = error(&mut nodes);
        assert!(liar.has_lied() && found.starts_with(&few), "{new}: {found}");
    }
    liar.says("", "");
    assert_eq!(nodes.fixed(), Ok(Some(height)));

    // He spends his bond. From then on, it takes three others.
    node.user("seller").send_omb(&nobody(), None).unwrap();
    node.mine(10, &nobody());
    council.vote(&node, last(&node));
    algorand.shows(&Contract::of(&council));
    assert_eq!(council.submit(&node, &[0, 1, 4]), "pending");
    assert_eq!(nodes.fixed(), Ok(Some(height)), "the last one is still final");
    assert_eq!(council.submit(&node, &[0, 1, 2, 4]), "final");
    assert_eq!(nodes.fixed(), Ok(Some(council.last.0)));
    let signers = &node.rpc.call("get_checkpoint", json!({}))["signers"];
    assert_eq!(
        (&signers[4]["counts"], &signers[4]["bond"]),
        (&json!(false), &json!("an output is spent"))
    );
}

#[test]
#[ignore = "needs ombred and ombre-wallet-rpc"]
fn the_program_and_ombred_know_the_same_signers() {
    for (network, profile) in [
        ("--testnet", ChainProfile::ARBITRUM_SEPOLIA),
        ("", ChainProfile::ARBITRUM_ONE),
    ] {
        let folder = folder(&format!("same{network}"));
        let more: Vec<&str> = [network].into_iter().filter(|name| !name.is_empty()).collect();
        let node = Ombred::start_network(&folder, &more);
        let answer = node.rpc.call("get_checkpoint", json!({}));
        let signers = answer["signers"].as_array().cloned().unwrap_or_default();
        let keys: Vec<&str> = signers
            .iter()
            .map(|signer| {
                assert!(signer["exempt"] == true && signer["counts"] == true);
                signer["key"].as_str().unwrap()
            })
            .collect();
        let lists = if keys.is_empty() {
            assert_eq!(answer["app_id"], 0);
            vec![]
        } else {
            vec![format!("1:0:{}:3:{}", answer["app_id"], keys.join(","))]
        };
        assert_eq!(profile.signers, lists, "{network}");
        assert_eq!(lists.is_empty(), network.is_empty());
    }
}
