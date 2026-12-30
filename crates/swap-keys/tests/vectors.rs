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

fn deals() -> HashMap<&'static str, (Deal, DealId)> {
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
        (field[0], (deal, id))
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
        KeyProof::from_bytes(bytes(field[3])).verify(&key, role(field[1]), deals[field[0]].1)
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

#[test]
fn escrows_have_the_expected_terms_and_addresses() {
    let deals = deals();
    for field in lines("escrow", 5) {
        let (deal, id) = &deals[field[0]];
        let (buyer, seller) = (share(field[1]).public(), share(field[2]).public());
        let terms = EscrowTerms::new(deal, &buyer, &seller).unwrap();
        // The nine words of the file, one after the other
        let words: Vec<Word> = (0..9).map(|i| word(&field[4][64 * i..64 * (i + 1)])).collect();
        assert_eq!(field[4].len(), 64 * 9);
        let account = |i: usize| -> EvmAddress { words[i][12..].try_into().unwrap() };
        let number = |i: usize| u128::from_be_bytes(words[i][16..].try_into().unwrap());
        let expected = EscrowTerms {
            buyer: account(0),
            seller: account(1),
            asset: account(2),
            amount: number(3),
            buyer_key: words[4],
            seller_key: words[5],
            t1: number(6).try_into().unwrap(),
            t2: number(7).try_into().unwrap(),
            deal_id: words[8],
        };
        assert_eq!(terms, expected, "terms of {}", field[0]);
        assert_eq!(terms.deal_id, id.to_word());
        assert_eq!(bytes(field[3]), deal.factory);
        assert_eq!(
            terms.escrow(&deal.factory),
            bytes(field[6]),
            "escrow of {}",
            field[0]
        );

        // Every term changes the address, and so does the factory.
        let changes: [fn(&mut EscrowTerms); 9] = [
            |t| t.buyer[19] ^= 1,
            |t| t.seller[0] ^= 1,
            |t| t.asset[7] ^= 1,
            |t| t.amount ^= 1,
            |t| t.buyer_key[31] ^= 1,
            |t| t.seller_key[0] ^= 1,
            |t| t.t1 ^= 1,
            |t| t.t2 ^= 1,
            |t| t.deal_id[5] ^= 1,
        ];
        let mut addresses = vec![terms.escrow(&deal.factory), terms.escrow(&[7; 20])];
        for change in changes {
            let mut other = terms.clone();
            change(&mut other);
            addresses.push(other.escrow(&deal.factory));
        }
        addresses.sort();
        addresses.dedup();
        assert_eq!(addresses.len(), 11);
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

#[test]
fn other_keys_follow_from_the_wallet() {
    for field in lines("account", 9) {
        let key = account_key(&word(field[0]), field[1].parse().unwrap());
        assert_eq!(to_hex(&*key), field[2]);
    }
}

/// The examples in EIP-1014 with the salt 0.
#[test]
fn contracts_come_to_the_addresses_of_the_standard() {
    let nobody = "0000000000000000000000000000000000000000";
    let beef = "deadbeef00000000000000000000000000000000";
    for (creator, code, address) in [
        (nobody, &[0][..], "4d1a2e2bb4f88f0250f26ffff098b0b30b26bf38"),
        (beef, &[0], "b928f69bb1d91cd65274e3c79d8986362984fda3"),
        (
            nobody,
            &[0xde, 0xad, 0xbe, 0xef],
            "70f2b2914a2a4b783faefb75f459a580616fcb5e",
        ),
        (nobody, &[], "e33c0c7f7df4809055c3eba6c09cfe4baf1bd9e0"),
    ] {
        assert_eq!(deployed(&bytes(creator), code), bytes(address));
    }
}
