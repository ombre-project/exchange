// SPDX-License-Identifier: BSD-3-Clause
//! Compares the library with tests/vectors.txt, which a separate Python implementation wrote and checks.

mod common;
use common::*;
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
