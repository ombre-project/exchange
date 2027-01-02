// SPDX-License-Identifier: BSD-3-Clause
//! The program, docs/protocol.md and tests/vectors.txt must say the same.

use swap_engine::message::{Body, Message, message_hash};
use swap_engine::*;
use swap_keys::*;

const DOCUMENT: &str = include_str!("../../../docs/protocol.md");
const VECTORS: &str = include_str!("../../../tests/vectors.txt");
const HOUR: u64 = 3600;

/// The cells of every row of the table with this heading.
fn table(heading: &str) -> Vec<Vec<&'static str>> {
    let start = DOCUMENT
        .find(heading)
        .unwrap_or_else(|| panic!("no table {heading}"));
    let rows = DOCUMENT[start..]
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with('|'));
    let rows: Vec<Vec<_>> = rows
        .map(|row| row.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    assert!(!rows.is_empty());
    rows
}

/// The first number in a text, in seconds: `within 1.5 hours`, `T1 minus 25.5 hours: hour 4.5`
fn hours(text: &str) -> u64 {
    let number = text
        .split(' ')
        .find_map(|word| word.trim_matches(':').parse::<f64>().ok())
        .unwrap();
    (number * HOUR as f64) as u64
}

fn from_hex(text: &str) -> Vec<u8> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn vectors(kind: &str, count: usize) -> Vec<Vec<&'static str>> {
    let lines = VECTORS
        .lines()
        .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '));
    let lines: Vec<Vec<_>> = lines.map(|line| line.split(' ').collect()).collect();
    assert_eq!(lines.len(), count, "lines of kind {kind}");
    lines
}

#[test]
fn the_times_are_those_of_section_6() {
    let profile = ChainProfile::ARBITRUM_ONE;
    let rows = table("| Confirmations | Average wait | The buyer decides | T1 | T2 |");
    assert_eq!(rows.len(), profile.times.len());
    for (row, times) in rows.iter().zip(profile.times) {
        assert_eq!(row[0], times.confirmations.to_string());
        assert_eq!(hours(row[2]), times.decide);
        assert_eq!(hours(row[3]), times.t1.into());
        assert_eq!(hours(row[4]), times.t2.into());
        assert_eq!(profile.times(times.confirmations), Some(times));

        // The reasons in the first table: half an hour to act, and the way through Ethereum.
        assert_eq!(
            u64::from(times.t1),
            times.decide + HOUR / 2 + profile.through_ethereum
        );
        assert_eq!(
            u64::from(times.t2),
            u64::from(times.t1) + HOUR / 2 + profile.through_ethereum
        );
        assert!(times.pay < times.missing && times.missing < times.decide);
    }
    let of = |name: &str| {
        let rows = table("| | Value | Reason |");
        rows.iter()
            .find(|row| row[0] == name)
            .unwrap_or_else(|| panic!("no row {name}"))[1]
    };
    let first = profile.times[0];
    assert_eq!(of("Confirmations"), first.confirmations.to_string());
    assert_eq!(hours(of("The seller sends the OMB")), first.pay);
    assert_eq!(
        of("The buyer gives up without a payment"),
        "after 1 hour and 40 minutes"
    );
    assert_eq!(first.missing, 100 * 60);
    assert_eq!(hours(of("The buyer decides")), first.decide);
    assert_eq!(
        (hours(of("T1")), hours(of("T2"))),
        (first.t1.into(), first.t2.into())
    );
    assert_eq!(
        (first.confirmations, first.t1, first.t2),
        (OMB_CONFIRMATIONS, T1_SECONDS, T2_SECONDS)
    );
}

#[test]
fn the_deadlines_are_those_of_section_6() {
    let profile = ChainProfile::ARBITRUM_ONE;
    let d = Deadlines::new(0, &profile.times[0], &profile);
    let rows = table("| | Safe deadline | Last moment, if Arbitrum One works |");
    let hour = |cell: &str| hours(&cell[cell.find("hour ").unwrap()..]);
    assert_eq!([hour(rows[0][1]), hour(rows[0][2])], [d.buyer_safe, d.t1]);
    assert_eq!(
        [hour(rows[1][1]), hour(rows[1][2])],
        [d.seller_safe, d.seller_last]
    );
    assert_eq!(d.buyer_last, d.t1 - 8 * HOUR);
    assert_eq!((d.pay, d.missing, d.decide), (5400, 6000, 4 * HOUR));
    // A node that tells nonsense cannot bring the program down.
    assert_eq!(Deadlines::new(u64::MAX, &profile.times[0], &profile).t2, u64::MAX);
}

#[test]
fn the_payments_are_those_of_section_10() {
    let profile = ChainProfile::ARBITRUM_ONE;
    let rows = table("| | Address | Decimals | Can the issuer freeze it? | Source |");
    assert_eq!(rows.len(), profile.assets.len());
    for (row, asset) in rows.iter().zip(profile.assets) {
        let address = if row[1] == "none" {
            vec![0; 20]
        } else {
            from_hex(row[1].trim_matches('`'))
        };
        assert_eq!(address, asset.address, "{}", asset.name);
        assert_eq!(row[0].split(' ').next(), Some(asset.name));
        assert_eq!(row[2], asset.decimals.to_string());
        assert_eq!(profile.asset(&asset.address), Some(asset));
        // Only USDT on Ethereum wants the allowance to be 0 first.
        assert!(!asset.approve_from_zero);
    }
    assert!(DOCUMENT.contains(&format!(
        "## 10. Payments on {} (chain ID {})",
        profile.name, profile.chain_id
    )));
    assert_eq!((profile.network, profile.factory), (Network::Mainnet, None));
    // Ombre's mainnet has no signers yet.
    assert!(profile.signers.is_empty());
}

#[test]
fn the_test_network_is_that_of_section_10() {
    let (real, test) = (ChainProfile::ARBITRUM_ONE, ChainProfile::ARBITRUM_SEPOLIA);
    let rows = table("| | Address | Decimals | Where it comes from |");
    assert_eq!(rows.len(), test.assets.len());
    for (row, asset) in rows.iter().zip(test.assets) {
        let address = match row[1] {
            "none" => vec![0; 20],
            address => from_hex(address.trim_matches('`')),
        };
        assert_eq!((row[0], address), (asset.name, asset.address.to_vec()));
        assert_eq!(row[2], asset.decimals.to_string());
        // The one that everybody can make behaves like USDT on Ethereum.
        assert_eq!(asset.for_tests, asset.name == "tUSDT");
        assert_eq!(asset.approve_from_zero, asset.for_tests);
    }
    let inbox = test.inbox.unwrap();
    let document = DOCUMENT.split_whitespace().collect::<Vec<_>>().join(" ");
    for text in [
        format!("The test network: {} (chain ID {})", test.name, test.chain_id),
        format!("Ethereum's test network Sepolia (chain ID {})", inbox.ethereum),
    ] {
        assert!(document.contains(&text), "{text}");
    }
    for (name, address) in [
        ("the Delayed Inbox", inbox.inbox),
        ("the Bridge", inbox.bridge),
        ("the Sequencer Inbox", inbox.sequencer_inbox),
        (
            "The address of the factory** is the same on every chain:",
            test.factory.unwrap(),
        ),
    ] {
        let start = document.find(&format!("{name} `0x"));
        let start = start.unwrap_or_else(|| panic!("no address of {name}")) + name.len() + 2;
        assert_eq!(from_hex(&document[start..start + 42]), address, "{name}");
    }
    assert_eq!(test.network, Network::Testnet);
    let signers = table("| Signer | Key |");
    let keys: Vec<&str> = signers.iter().map(|row| row[1].trim_matches('`')).collect();
    let app_id = document.split("the application `").nth(1).unwrap();
    let app_id = &app_id[..app_id.find('`').unwrap()];
    assert_eq!(test.signers, [format!("1:0:{app_id}:3:{}", keys.join(","))]);
    // The rules and all times are those of Arbitrum One.
    let same = ChainProfile {
        name: real.name,
        chain_id: real.chain_id,
        network: real.network,
        signers: real.signers,
        factory: real.factory,
        inbox: real.inbox,
        assets: real.assets,
        ..test
    };
    assert!(same == real);
    // The private chains only have other numbers.
    let private = ChainProfile::PRIVATE;
    assert_eq!(private.network, Network::Regtest);
    assert!(private.signers.is_empty());
    let numbers = (private.chain_id, private.inbox.unwrap().ethereum);
    assert_eq!(numbers, (31_337, 31_338));
    let mut inbox = private.inbox;
    inbox.as_mut().unwrap().ethereum = 11_155_111;
    let same = ChainProfile {
        name: test.name,
        chain_id: test.chain_id,
        network: test.network,
        signers: test.signers,
        inbox,
        ..private
    };
    assert!(same == test && private.name != test.name);
}

#[test]
fn the_signers_are_at_work_as_long_as_section_9_says() {
    let document = DOCUMENT.split_whitespace().collect::<Vec<_>>().join(" ");
    let most = document
        .split("If the last checkpoint has more than ")
        .nth(1)
        .unwrap();
    let most: u64 = most.split(' ').next().unwrap().parse().unwrap();
    let node = OmbreNode {
        nettype: "testnet".into(),
        genesis: Network::Testnet.genesis(),
        height: 1000,
        synchronized: true,
    };
    // The last block has the height 999.
    assert!(node.is_settled(Some(999 - most)) && !node.is_settled(Some(998 - most)));
}

/// A number with a comma in front of every three digits.
fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    let parts: Vec<&str> = digits
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|part| str::from_utf8(part).unwrap())
        .collect();
    parts.join(",")
}

#[test]
fn the_way_through_ethereum_is_that_of_sections_9_and_10() {
    let profile = ChainProfile::ARBITRUM_ONE;
    let inbox = profile.inbox.unwrap();
    let rows = table("| Contract | Address on Ethereum | What the program needs it for |");
    let expected = [
        ("Delayed Inbox", inbox.inbox),
        ("Bridge", inbox.bridge),
        ("Sequencer Inbox", inbox.sequencer_inbox),
    ];
    assert_eq!(rows.len(), expected.len());
    for (row, (name, address)) in rows.iter().zip(expected) {
        assert_eq!(
            (row[0], from_hex(row[1].trim_matches('`'))),
            (name, address.to_vec())
        );
    }
    let document = DOCUMENT.split_whitespace().collect::<Vec<_>>().join(" ");
    let gas = profile.gas.deposit + profile.gas.force;
    assert_eq!(profile.fee_margin, 5);
    for text in [
        format!("from Ethereum (chain ID {})", inbox.ethereum),
        format!("in no block after {} minutes", profile.stuck_after / 60),
        format!(
            "both gas limits, {} gas together, at twice the current price",
            with_commas(gas)
        ),
        format!(
            "allow {} times the current price",
            with_commas(profile.urgent_margin.into())
        ),
        "their full gas limits at five times the current price".into(),
    ] {
        assert!(document.contains(&text), "{text}");
    }
}

#[test]
fn whose_turn_it_is_fits_the_vectors() {
    for line in vectors("turn", 84) {
        let state = match line[0] {
            "open" => EscrowState::Open,
            "ready" => EscrowState::Ready,
            "claimed" => EscrowState::Claimed,
            "refunded" => EscrowState::Refunded,
            other => panic!("{other}"),
        };
        let expected = match line[4] {
            "buyer" => Some(Role::Buyer),
            "seller" => Some(Role::Seller),
            "nobody" => None,
            other => panic!("{other}"),
        };
        let [age, t1, t2] = [1, 2, 3].map(|i| line[i].parse::<u64>().unwrap());
        assert_eq!(turn(state, age, t1 as u32, t2 as u32), expected, "{line:?}");
        assert_eq!(turn(EscrowState::None, age, t1 as u32, t2 as u32), None);
    }
}

/// Python has written these messages from the tables in section 7.
#[test]
fn the_messages_have_the_expected_bytes() {
    let messages: Vec<Vec<u8>> = vectors("message", 4)
        .iter()
        .map(|line| from_hex(line[1]))
        .collect();
    let decoded: Vec<Message> = messages
        .iter()
        .map(|bytes| Message::decode(bytes).unwrap())
        .collect();
    for (message, bytes) in decoded.iter().zip(&messages) {
        assert_eq!(&message.encode(), bytes);
    }

    let deal = &vectors("deal", 5)[0];
    let id: Word = from_hex(deal[14]).try_into().unwrap();
    let [first, second, third, fourth] = &decoded[..] else {
        panic!()
    };
    assert_eq!((first.deal, first.before), ([0; 32], [0; 32]));
    for (n, message) in [second, third, fourth].into_iter().enumerate() {
        assert_eq!((message.deal, message.before), (id, message_hash(&messages[n])));
    }

    let Body::Take {
        trade,
        role,
        account,
        nonce,
    } = &first.body
    else {
        panic!()
    };
    assert_eq!(*role, Role::Buyer);
    assert_eq!(
        [&account[..], &nonce[..]],
        [from_hex(deal[8]), from_hex(deal[12])]
    );
    assert_eq!(trade.omb_amount.to_string(), deal[2]);
    assert_eq!(trade.confirmations.to_string(), deal[3]);
    assert_eq!(trade.asset.to_vec(), from_hex(deal[6]));
    assert_eq!(trade.asset_amount.to_string(), deal[7]);
    let Body::Accept {
        account,
        nonce,
        open_by,
    } = &second.body
    else {
        panic!()
    };
    assert_eq!(
        [&account[..], &nonce[..]],
        [from_hex(deal[9]), from_hex(deal[13])]
    );
    assert_eq!(*open_by, 1_800_001_800);

    let Body::BuyerKeys(buyer) = &third.body else {
        panic!()
    };
    let Body::SellerKeys {
        keys: seller,
        address,
        reserve,
    } = &fourth.body
    else {
        panic!()
    };
    assert_eq!(reserve.address.len(), 95);
    assert!(reserve.proof.starts_with("ReserveProofV2"));
    // The proofs are good, and the keys lead to the address.
    let deal = Deal {
        network: Network::Regtest,
        omb_amount: trade.omb_amount,
        omb_confirmations: trade.confirmations,
        chain_id: deal[4].parse().unwrap(),
        factory: from_hex(deal[5]).try_into().unwrap(),
        asset: trade.asset,
        asset_amount: trade.asset_amount,
        buyer: from_hex(deal[8]).try_into().unwrap(),
        seller: *account,
        t1_seconds: deal[10].parse().unwrap(),
        t2_seconds: deal[11].parse().unwrap(),
        buyer_nonce: from_hex(deal[12]).try_into().unwrap(),
        seller_nonce: *nonce,
    };
    let deal_id = deal.id().unwrap();
    assert_eq!(deal_id.to_word(), id);
    let [a, b] = [(buyer, Role::Buyer), (seller, Role::Seller)].map(|(keys, role)| {
        let public = PublicShare::from_bytes(&keys.public).unwrap();
        KeyProof::from_bytes(keys.proof)
            .verify(&public, role, deal_id)
            .unwrap();
        (public, ViewShare::from_bytes(&keys.view).unwrap())
    });
    let joint = JointAccount::new([&a.0, &b.0], [&a.1, &b.1]).unwrap();
    assert_eq!(&joint.address(Network::Regtest), address);
}
