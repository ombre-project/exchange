// SPDX-License-Identifier: BSD-3-Clause
//! Nodes of Algorand that tell the truth, know nothing, or lie.

use super::*;
use crate::checkpoint::tests::signers;
use crate::rpc::tests::{Fake, ok, with_status};
use serde_json::{Value, json};
use swap_keys::Network;

/// What Algorand's TestNet said about the contract of Ombre's testnet on 30 December 2026, a few days before that
/// testnet began. So the last decision is block 0. The two programs of the contract are left out.
const REAL: &str = include_str!("testnet.json");

fn block(height: u64) -> Checkpoint {
    Checkpoint {
        height,
        hash: [height as u8; 32],
    }
}

/// The contract of a list with bonds, whose last decisions are these two.
fn contract(list: &SignerList, last: Checkpoint, before: Checkpoint) -> Value {
    let entry = |name: &str, bytes: Vec<u8>| {
        let (key, bytes) = (BASE64_STANDARD.encode(name), BASE64_STANDARD.encode(bytes));
        json!({"key": key, "value": {"bytes": bytes, "type": 1, "uint": 0}})
    };
    let vote = |block: Checkpoint| [&block.height.to_be_bytes()[..], &block.hash].concat();
    let mut state = vec![entry("latest", [vote(last), vote(before)].concat())];
    for (place, signer) in list.signers.iter().enumerate() {
        let signer = [&signer.key[..], &[u8::from(signer.exempt)], &vote(block(0))].concat();
        state.push(entry(&place.to_string(), signer));
    }
    json!({"id": list.app_id, "params": {"global-state": state}})
}

fn algorand(fakes: &[&Fake]) -> Algorand {
    let sources: Vec<String> = fakes.iter().map(|fake| fake.url.clone()).collect();
    Algorand::new(&sources, None).unwrap()
}

/// What follows from one answer.
fn ask(list: &SignerList, answer: String, checkpoint: Checkpoint) -> Result<(), String> {
    let fake = Fake::new(vec![answer]);
    let result = algorand(&[&fake]).confirm(list, checkpoint);
    result.map_err(|error| error.0.replace(&fake.url, "URL"))
}

#[test]
fn the_real_contract_is_understood() {
    let testnet = signers("testnet");
    let list = testnet.lists.last().unwrap();
    let genesis = Checkpoint {
        height: 0,
        hash: Network::Testnet.genesis(),
    };
    assert_eq!(ask(list, ok(REAL), genesis), Ok(()));
    let error = ask(list, ok(REAL), block(5)).unwrap_err();
    assert!(
        error.contains("at block 5. It names block 0 and before that block 0"),
        "{error}"
    );
}

#[test]
fn the_last_two_decisions_count() {
    let bonds = signers("bonds");
    let list = bonds.lists.last().unwrap();
    let answer = || ok(contract(list, block(510), block(505)));
    assert_eq!(ask(list, answer(), block(510)), Ok(()));
    assert_eq!(ask(list, answer(), block(505)), Ok(()));
    let another = Checkpoint {
        hash: [1; 32],
        ..block(510)
    };
    // One is too old for the contract, one is newer than what this node knows, and one is another block.
    for wrong in [block(500), block(515), another] {
        let error = ask(list, answer(), wrong).unwrap_err();
        let expected = format!(
            "URL: the contract of the signers does not confirm the checkpoint of your Ombre node at block {}. It names \
             block 510 and before that block 505.",
            wrong.height
        );
        assert!(error.starts_with(&expected), "{error}");
    }
}

#[test]
fn only_the_contract_of_the_signers_counts() {
    let bonds = signers("bonds");
    let list = bonds.lists.last().unwrap();
    let good = contract(list, block(510), block(505));
    let change = |change: &dyn Fn(&mut Value)| {
        let mut answer = good.clone();
        change(&mut answer);
        ask(list, ok(answer), block(510)).unwrap_err()
    };
    let state = |answer: &mut Value, place: usize, bytes: &dyn Fn(Vec<u8>) -> Vec<u8>| {
        let entry = &mut answer["params"]["global-state"][place]["value"]["bytes"];
        let old = BASE64_STANDARD.decode(entry.as_str().unwrap()).unwrap();
        *entry = BASE64_STANDARD.encode(bytes(old)).into();
    };
    let another = "URL: this is not the contract of Ombre's checkpoint signers";
    // The entries of the five signers begin with number 1.
    let flip = |at: usize| {
        move |mut bytes: Vec<u8>| {
            bytes[at] ^= 1;
            bytes
        }
    };
    for wrong in [
        change(&|answer| answer["id"] = 4714.into()),
        change(&|answer| answer["id"] = Value::Null),
        change(&|answer| state(answer, 1, &flip(0))),
        change(&|answer| state(answer, 5, &flip(31))),
        // This signer has a bond, or has none, but not in the list.
        change(&|answer| state(answer, 1, &flip(32))),
        change(&|answer| state(answer, 5, &flip(32))),
        // The first contract did not say that.
        change(&|answer| state(answer, 1, &|old| [&old[..32], &old[33..]].concat())),
        change(&|answer| state(answer, 1, &|old| [old, vec![0]].concat())),
        change(&|answer| drop(answer["params"]["global-state"].as_array_mut().unwrap().pop())),
        change(&|answer| {
            let state = answer["params"]["global-state"].as_array_mut().unwrap();
            let mut one_more = state[5].clone();
            one_more["key"] = BASE64_STANDARD.encode("5").into();
            state.push(one_more);
        }),
        change(&|answer| answer["params"] = Value::Null),
        change(&|answer| *answer = json!([])),
    ] {
        assert_eq!(wrong, another);
    }
    // The state of a vote is nobody's business.
    let mut voted = good.clone();
    state(&mut voted, 3, &flip(40));
    assert_eq!(ask(list, ok(voted), block(510)), Ok(()));

    let nothing = "URL: the contract of Ombre's checkpoint signers names no decision";
    for wrong in [
        change(&|answer| state(answer, 0, &|old| old[..79].to_vec())),
        change(&|answer| state(answer, 0, &|old| [old, vec![0; 40]].concat())),
        change(&|answer| answer["params"]["global-state"][0]["key"] = "TGF0ZXN0".into()),
        change(&|answer| answer["params"]["global-state"][0]["value"]["bytes"] = "no base64".into()),
        change(&|answer| answer["params"]["global-state"][0]["value"] = 5.into()),
    ] {
        assert_eq!(wrong, nothing);
    }
    let missing = json!({"message": "application does not exist\u{1b}[31m"}).to_string();
    for (answer, expected) in [
        (
            with_status("404 Not Found", "", &missing),
            "URL: HTTP status 404 Not Found: application does not exist[31m",
        ),
        (
            with_status("503 Service Unavailable", "", "<html>"),
            "URL: HTTP status 503 Service Unavailable",
        ),
        (ok("<html>"), "URL: no JSON: expected value at line 1 column 1"),
    ] {
        assert_eq!(ask(list, answer, block(510)).unwrap_err(), expected);
    }
}

#[test]
fn of_several_servers_two_must_agree() {
    let bonds = signers("bonds");
    let list = bonds.lists.last().unwrap();
    let good = || Fake::new(vec![ok(contract(list, block(510), block(505)))]);
    let behind = || Fake::new(vec![ok(contract(list, block(500), block(495)))]);
    let broken = || Fake::new(vec![String::new()]);
    let confirms = |fakes: &[Fake]| {
        let fakes: Vec<&Fake> = fakes.iter().collect();
        algorand(&fakes).confirm(list, block(510)).is_ok()
    };
    for (fakes, expected) in [
        (vec![], true), // the user wants to rely on the signatures alone
        (vec![good()], true),
        (vec![behind()], false),
        (vec![good(), good()], true),
        (vec![good(), broken()], false),
        (vec![behind(), good()], false),
        (vec![good(), broken(), good()], true),
        (vec![behind(), good(), good()], true),
        (vec![good(), behind(), broken()], false),
    ] {
        assert_eq!(confirms(&fakes), expected);
    }
}

#[test]
fn nobody_is_asked_more_often_than_necessary() {
    let bonds = signers("bonds");
    let list = bonds.lists.last().unwrap();
    let answer = |last, before| ok(contract(list, block(last), block(before)));
    let fake = Fake::new(vec![answer(505, 500), answer(510, 505), answer(515, 510)]);
    let mut algorand = algorand(&[&fake]);
    let asked = || fake.asked.lock().unwrap().len();
    // The contract is behind. That does not change at once, so the answer is good for a while.
    let first = algorand.confirm(list, block(510)).unwrap_err();
    assert_eq!(algorand.confirm(list, block(510)), Err(first.clone()));
    assert_eq!(algorand.confirm(list, block(515)), Err(first));
    assert_eq!(asked(), 1);
    std::thread::sleep(PAUSE);
    for _ in 0..3 {
        assert_eq!(algorand.confirm(list, block(510)), Ok(()));
    }
    assert_eq!(asked(), 2, "a decision is for good");
    assert_eq!(algorand.confirm(list, block(515)), Ok(()));
    assert_eq!(asked(), 3);
}

#[test]
fn a_server_gets_its_key() {
    let bonds = signers("bonds");
    let list = bonds.lists.last().unwrap();
    let fake = Fake::new(vec![ok(contract(list, block(510), block(505)))]);
    let source = format!("{}/algorand/ X-API-Key: a secret: key", fake.url);
    let mut algorand = Algorand::new(&[source], None).unwrap();
    assert_eq!(algorand.confirm(list, block(510)), Ok(()));
    let head = fake.asked.lock().unwrap()[0].1.clone();
    assert!(
        head.starts_with("get /algorand/v2/applications/4713 http/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains("\r\nx-api-key: a secret: key\r\n"), "{head}");
    for wrong in [
        "https://host secret",
        "https://host X API: secret",
        "https://host : secret",
        "https://host X-API-Key: sec\nret",
        "ftp://host",
        "",
    ] {
        let error = Algorand::new(&[wrong.into()], None).err().unwrap().0;
        assert!(!error.contains("sec"), "{error}");
    }
}
