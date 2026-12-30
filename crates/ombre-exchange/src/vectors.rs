// SPDX-License-Identifier: BSD-3-Clause
//! Compares the program with tests/vectors.txt, which a separate Python implementation wrote and checks.

use crate::backup;
use crate::offer::{Offer, decode, encode};
use swap_engine::ChainProfile;
use swap_keys::{account_key, backup_key};
use swap_nodes::Accounts;

/// The fields of every line of one kind. The number of lines is fixed, so that a cut-off file cannot pass.
fn lines(kind: &str, count: usize) -> Vec<Vec<&'static str>> {
    let lines = include_str!("../../../tests/vectors.txt").lines();
    let lines = lines.filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '));
    let lines: Vec<Vec<&str>> = lines.map(|line| line.split(' ').collect()).collect();
    assert_eq!(lines.len(), count, "lines of kind {kind}");
    lines
}

fn bytes(hex: &str) -> Vec<u8> {
    let byte = |pair: &[u8]| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap();
    hex.as_bytes().chunks(2).map(byte).collect()
}

fn array<const N: usize>(hex: &str) -> [u8; N] {
    bytes(hex).try_into().unwrap()
}

#[test]
fn offers_have_these_bytes() {
    let profile = ChainProfile::ARBITRUM_SEPOLIA;
    let offers = [
        "sell 1 to 40 OMB at 0.05 USDC",
        "buy 2.5 to 1000 OMB at 0.00001 ETH with 60 confirmations",
    ];
    let offers = offers.map(|text| Offer::read(text, &profile).unwrap());
    let line = &lines("offers", 1)[0];
    assert_eq!(line[0], profile.chain_id.to_string());
    assert_eq!(encode(&offers, &profile), bytes(line[1]));
    assert_eq!(decode(&bytes(line[1]), &profile), Ok(offers.to_vec()));
}

#[test]
fn accounts_have_these_addresses() {
    for line in lines("account", 9) {
        let key = account_key(&array(line[0]), line[1].parse().unwrap());
        assert_eq!(*key, array(line[2]));
        assert_eq!(Accounts::default().add(key), Some(array(line[3])));
    }
}

#[test]
fn backups_can_be_read() {
    for line in lines("backup", 3) {
        let (key, file) = (backup_key(&array(line[0])), bytes(line[2]));
        assert_eq!(backup::height(&file), Ok(line[1].parse().unwrap()));
        let entries: Vec<Vec<u8>> = line[3..].iter().copied().map(bytes).collect();
        assert_eq!(entries.len(), 4);
        assert_eq!(backup::entries(&file, &key), Ok(entries));
    }
}
