// SPDX-License-Identifier: BSD-3-Clause
//! Compares the signed transactions with tests/vectors.txt, where a separate Python implementation has made the same
//! ones. This needs no node.

use std::collections::BTreeMap;
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;
use zeroize::Zeroizing;

const VECTORS: &str = include_str!("../../../tests/vectors.txt");
/// Nobody listens there.
const NOWHERE: [&str; 2] = ["http://127.0.0.1:1", "http://127.0.0.1:2"];

/// The fields of every line of one kind. The number of lines is fixed, so that a cut-off file cannot pass.
fn lines(kind: &str, count: usize) -> Vec<Vec<&'static str>> {
    let lines = VECTORS
        .lines()
        .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '));
    let lines: Vec<Vec<_>> = lines.map(|line| line.split(' ').collect()).collect();
    assert_eq!(lines.len(), count, "lines of kind {kind}");
    lines
}

fn from_hex(text: &str) -> Vec<u8> {
    let pairs = (0..text.len()).step_by(2);
    pairs
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn bytes<const N: usize>(text: &str) -> [u8; N] {
    from_hex(text).try_into().unwrap()
}

fn number<T: core::str::FromStr<Err: core::fmt::Debug>>(text: &str) -> T {
    text.parse().unwrap()
}

/// The terms of an escrow in the vectors, its address, its factory, and the secrets of both sides.
struct Known {
    terms: EscrowTerms,
    escrow: EvmAddress,
    factory: EvmAddress,
    secrets: [SpendShare; 2],
    chain_id: u64,
}

fn escrows() -> BTreeMap<&'static str, Known> {
    let chains: BTreeMap<_, u64> = lines("deal", 5)
        .iter()
        .map(|field| (field[0], number(field[4])))
        .collect();
    let escrows = lines("escrow", 5).into_iter().map(|field| {
        let words: Vec<Word> = from_hex(field[4]).as_chunks::<32>().0.to_vec();
        let address = |n: usize| core::array::from_fn(|i| words[n][i + 12]);
        let number = |n: usize| u128::from_be_bytes(core::array::from_fn(|i| words[n][i + 16]));
        let terms = EscrowTerms {
            buyer: address(0),
            seller: address(1),
            asset: address(2),
            amount: number(3),
            buyer_key: words[4],
            seller_key: words[5],
            t1: number(6) as u32,
            t2: number(7) as u32,
            deal_id: words[8],
        };
        let known = Known {
            terms,
            escrow: bytes(field[6]),
            factory: bytes(field[3]),
            secrets: [field[1], field[2]].map(|secret| SpendShare::from_evm_word(&bytes(secret)).unwrap()),
            chain_id: chains[field[0]],
        };
        (field[0], known)
    });
    escrows.collect()
}

fn nodes(chain_id: u64, key: Word) -> (EvmNodes, EvmAddress) {
    let mut accounts = Accounts::default();
    let account = accounts.add(Zeroizing::new(key)).unwrap();
    let profile = ChainProfile {
        chain_id,
        ..ChainProfile::ARBITRUM_ONE
    };
    let nodes = EvmNodes::new(profile, &NOWHERE, accounts).unwrap();
    (nodes.through_ethereum(NOWHERE[0], account).unwrap(), account)
}

#[test]
fn every_transaction_has_the_expected_bytes() {
    let (known, mut kinds) = (escrows(), Vec::new());
    for field in lines("transaction", 24) {
        let what = format!("{} {}", field[0], field[1]);
        let escrow = &known[field[0]];
        let (mut nodes, account) = nodes(escrow.chain_id, bytes(field[2]));
        assert_eq!(account, bytes(field[3]), "{what}: the address of the account");
        let (nonce, max_fee, gas_limit) = (number(field[4]), number(field[5]), number(field[6]));
        let expected = Signed {
            hash: bytes(field[7]),
            raw: from_hex(field[8]),
        };
        let mut details = field[1].split(':');
        kinds.push(details.next().unwrap());
        let details: Vec<&str> = details.collect();
        let signed = if field[1].starts_with("inbox") {
            // The data are taken from the transaction itself. How they are made is tested with real contracts.
            let data = expected
                .raw
                .windows(4)
                .position(|four| four == [0xb7, 0x54, 0x36, 0xbb])
                .unwrap();
            let end = expected.raw.len() - 68; // the access list and the signature follow
            let passage = Passage {
                force: false,
                to: bytes(details[0]),
                data: expected.raw[data..end].to_vec(),
            };
            nodes.sign_on_ethereum(&EthereumOrder {
                passage: &passage,
                nonce,
                gas_limit,
                max_fee,
            })
        } else {
            let mut open_between = (1, 2);
            let call = match field[1].split(':').next().unwrap() {
                "approve" => Call::Approve(number(details[0])),
                "open" => {
                    open_between = (number(details[0]), number(details[1]));
                    Call::Open
                }
                "ready" => Call::Ready,
                "claim" => Call::Claim,
                "refund" => Call::Refund,
                "payout" => Call::Payout,
                "payoutTo" => Call::PayoutTo(bytes(details[0])),
                other => panic!("unknown call {other}"),
            };
            let secret = match call {
                Call::Refund => Some(&escrow.secrets[0]),
                Call::Claim => Some(&escrow.secrets[1]),
                _ => None,
            };
            nodes.sign(&Order {
                call,
                chain_id: escrow.chain_id,
                account,
                nonce,
                factory: escrow.factory,
                escrow: escrow.escrow,
                terms: &escrow.terms,
                open_between,
                secret,
                gas_limit,
                max_fee,
            })
        };
        assert_eq!(signed.unwrap(), expected, "{what}");
    }
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds.len(), 8);
}

#[test]
fn what_does_not_fit_is_not_signed() {
    let known = &escrows()["eth"];
    let (mut nodes, account) = nodes(known.chain_id, [7; 32]);
    let order = |call, chain_id, account, secret| Order {
        call,
        chain_id,
        account,
        nonce: 0,
        factory: known.factory,
        escrow: known.escrow,
        terms: &known.terms,
        open_between: (1, 2),
        secret,
        gas_limit: 1,
        max_fee: 1,
    };
    let chain_id = known.chain_id;
    assert!(nodes.sign(&order(Call::Ready, chain_id, account, None)).is_ok());
    for (wrong, why) in [
        (order(Call::Ready, chain_id + 1, account, None), "another chain"),
        (
            order(Call::Ready, chain_id, [1; 20], None),
            "the key of the account is missing",
        ),
        (order(Call::Claim, chain_id, account, None), "without its secret"),
        (
            order(Call::Deposit([0; 32]), chain_id, account, None),
            "no transaction of a swap on this chain",
        ),
        (
            order(Call::Force([0; 32]), chain_id, account, None),
            "no transaction of a swap on this chain",
        ),
        (
            order(Call::Errand, chain_id, account, None),
            "no transaction of a swap on this chain",
        ),
    ] {
        let error = nodes.sign(&wrong).unwrap_err();
        assert!(error.0.contains(why), "{error}");
    }
    // Neither 0 nor the order of the curve is a secret key.
    let mut accounts = Accounts::default();
    let order = bytes("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141");
    assert_eq!(accounts.add(Zeroizing::new([0; 32])), None);
    assert_eq!(accounts.add(Zeroizing::new(order)), None);
}

#[test]
fn a_chain_needs_two_different_sources() {
    let new = |sources: &[&str]| {
        let nodes = EvmNodes::new(ChainProfile::ARBITRUM_ONE, sources, Accounts::default());
        nodes.map(drop).map_err(|error| error.0)
    };
    let good = "http://127.0.0.1:8545";
    assert_eq!(new(&[good, "http://127.0.0.1:8546/path"]), Ok(()));
    for sources in [
        &[][..],
        &[good],
        &[good, good],
        &[good, "http://127.0.0.1:8545/"],
        &[good, "http://127.0.0.1:8545/path"],
        &[good, NOWHERE[0], good],
        &["https://example.com/key", "https://example.com/another-key"],
    ] {
        assert!(
            new(sources).unwrap_err().contains("two different sources"),
            "{sources:?}"
        );
    }
    for wrong in [
        "",
        "http://localhost:8545",
        "http://127.0.0.1",
        "http://127.0.0.1:",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:+80",
        "http://127.0.0.1:080",
        "http://127.0.0.1:80:80",
        "http://127.0.0.1:80@example.com",
        "http://127.0.0.1:80.example.com",
        "http://127.0.0.1.example.com:80",
        "http://example.com@127.0.0.1:80",
        "http://127.0.0.1:80#x",
        " http://127.0.0.1:80",
        "ws://127.0.0.1:80",
    ] {
        let error = new(&[good, wrong]).unwrap_err();
        assert!(
            error.contains("only https://HOST and http://127.0.0.1:PORT"),
            "{wrong}: {error}"
        );
    }
    // Without the contracts on Ethereum, there is no way through it.
    let base = ChainProfile {
        inbox: None,
        ..ChainProfile::ARBITRUM_ONE
    };
    let nodes = EvmNodes::new(base, &NOWHERE, Accounts::default()).unwrap();
    assert!(
        nodes
            .through_ethereum(good, [1; 20])
            .err()
            .unwrap()
            .0
            .contains("no way through Ethereum")
    );
}
