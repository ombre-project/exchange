// SPDX-License-Identifier: BSD-3-Clause
//! Compares the library with tests/vectors.txt, which a separate Python implementation wrote and checks.

mod common;
use common::*;
use curve25519_dalek::scalar::Scalar;
use sha3::{Digest, Keccak256};
use std::collections::HashMap;
use swap_keys::*;

const VECTORS: &str = include_str!("../../../tests/vectors.txt");

/// The fields of every line of one kind. The number of lines is fixed, so that a cut-off file cannot pass.
fn lines(kind: &str, count: usize) -> Vec<Vec<&'static str>> {
    let lines: Vec<Vec<_>> = VECTORS
        .lines()
        .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '))
        .map(|line| line.split(' ').collect())
        .collect();
    assert_eq!(lines.len(), count, "lines of kind {kind}");
    lines
}

fn share(hex: &str) -> SpendShare {
    SpendShare::from_evm_word(&word(hex)).unwrap()
}

fn view_share(hex: &str) -> ViewShare {
    let mut bytes = word(hex);
    bytes.reverse();
    ViewShare::from_bytes(&bytes).unwrap()
}

fn role(name: &str) -> Role {
    match name {
        "buyer" => Role::Buyer,
        "seller" => Role::Seller,
        _ => panic!("unknown role {name}"),
    }
}

fn deals() -> HashMap<&'static str, DealId> {
    let deals = lines("deal", 5).into_iter().map(|field| {
        let deal = Deal {
            network: match field[1] {
                "mainnet" => Network::Mainnet,
                "testnet" => Network::Testnet,
                "stagenet" => Network::Stagenet,
                "regtest" => Network::Regtest,
                name => panic!("unknown network {name}"),
            },
            omb_amount: field[2].parse().unwrap(),
            omb_confirmations: field[3].parse().unwrap(),
            chain_id: field[4].parse().unwrap(),
            factory: bytes(field[5]),
            asset: bytes(field[6]),
            asset_amount: field[7].parse().unwrap(),
            buyer: bytes(field[8]),
            seller: bytes(field[9]),
            t1_seconds: field[10].parse().unwrap(),
            t2_seconds: field[11].parse().unwrap(),
            buyer_nonce: word(field[12]),
            seller_nonce: word(field[13]),
        };
        let id = deal.id().unwrap();
        assert_eq!(to_hex(&id.to_word()), field[14], "deal {}", field[0]);
        (field[0], id)
    });
    deals.collect()
}

#[test]
fn shares_have_the_expected_keys_and_commitments() {
    for field in lines("share", 99) {
        let share = share(field[0]);
        assert_eq!(to_hex(&*share.to_evm_word()), field[0]);
        assert_eq!(
            to_hex(&share.public().to_bytes()),
            field[1],
            "public key of {}",
            field[0]
        );
        assert_eq!(
            to_hex(&share.public().commitment()),
            field[2],
            "commitment of {}",
            field[0]
        );
        assert_eq!(PublicShare::from_bytes(&word(field[1])), Ok(share.public()));
    }
}

#[test]
fn bad_secrets_are_refused() {
    for field in lines("bad-secret", 11) {
        let result = SpendShare::from_evm_word(&word(field[0]));
        assert_eq!(result.unwrap_err(), KeyError::BadSecret, "{}", field[1]);
    }
}

#[test]
fn bad_points_are_refused() {
    for field in lines("bad-point", 63) {
        assert_eq!(
            PublicShare::from_bytes(&word(field[0])),
            Err(KeyError::BadPoint),
            "{}",
            field[1]
        );
    }
}

#[test]
fn deals_have_the_expected_ids() {
    assert_eq!(deals().len(), 5);
}

#[test]
fn proofs_are_judged_like_in_python() {
    let deals = deals();
    let result = |field: &[&str]| {
        let key = PublicShare::from_bytes(&word(field[2])).unwrap();
        KeyProof::from_bytes(bytes(field[3])).verify(&key, role(field[1]), deals[field[0]])
    };
    for field in lines("proof", 10) {
        assert_eq!(result(&field), Ok(()), "{field:?}");
    }
    for field in lines("bad-proof", 9) {
        assert_eq!(result(&field), Err(KeyError::BadProof), "{}", field[4]);
    }
}

#[test]
fn joint_accounts_have_the_expected_keys_and_addresses() {
    for field in lines("joint", 8) {
        let (buyer, seller) = (share(field[0]), share(field[1]));
        let views = [&view_share(field[2]), &view_share(field[3])];
        let joint = JointAccount::new([&buyer.public(), &seller.public()], views).unwrap();
        let spend_key = joint.spend_key(&buyer, &seller).unwrap();
        assert_eq!(to_hex(&*spend_key.to_bytes()), field[4]);
        assert_eq!(to_hex(&*joint.view_key().to_bytes()), field[5]);
        assert_eq!(joint.address(Network::Mainnet), field[6]);
        assert_eq!(joint.address(Network::Regtest), field[6]);
        assert_eq!(joint.address(Network::Testnet), field[7]);
        assert_eq!(joint.address(Network::Stagenet), field[8]);
    }
}

/// One hash over the commitments of many secrets, as tests/vectors.txt describes it.
fn chain(secrets: impl Iterator<Item = Scalar>) -> String {
    let link = |hash: Word, secret: Scalar| {
        let share = SpendShare::from_bytes(&secret.to_bytes()).unwrap();
        Keccak256::new()
            .chain_update(hash)
            .chain_update(share.public().commitment())
            .finalize()
            .into()
    };
    to_hex(&secrets.fold([0; 32], link))
}

#[test]
fn numbers_next_to_powers_of_two_have_the_expected_commitments() {
    let mut powers = vec![Scalar::ONE];
    for k in 0..252 {
        powers.push(powers[k] + powers[k]);
    }
    let next_to = |power: &Scalar| [power - Scalar::ONE, *power, power + Scalar::ONE];
    let below_l = powers[..252].iter().map(|power| -power);
    let secrets: Vec<_> = powers[1..].iter().flat_map(next_to).chain(below_l).collect();
    let line = &lines("powers", 1)[0];
    assert_eq!(line[0], secrets.len().to_string());
    assert_eq!(line[1], chain(secrets.into_iter()));
}

/// One million secrets. contracts/test/Million.t.sol does the same with the contract.
#[test]
fn a_million_secrets_have_the_expected_commitments() {
    let series = lines("series", 17);
    let mut name = [0; 32];
    name[..21].copy_from_slice(b"Ombre Exchange series");
    let secret = |i: u64| {
        let number = Keccak256::new()
            .chain_update(name)
            .chain_update([0; 24])
            .chain_update(i.to_be_bytes());
        let mut word: Word = number.finalize().into();
        word.reverse();
        Scalar::from_bytes_mod_order(word)
    };
    std::thread::scope(|scope| {
        for line in &series {
            scope.spawn(move || {
                let [first, count] = [0, 1].map(|field| line[field].parse::<u64>().unwrap());
                assert_eq!(
                    line[2],
                    chain((first..first + count).map(secret)),
                    "series {first}"
                );
            });
        }
    });
    let million: u64 = series[1..]
        .iter()
        .map(|line| line[1].parse::<u64>().unwrap())
        .sum();
    assert_eq!(million, 1_000_000);
}
