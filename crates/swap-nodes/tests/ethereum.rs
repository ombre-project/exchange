// SPDX-License-Identifier: BSD-3-Clause
//! The way through Ethereum with real nodes. Anvil runs stand-ins for Arbitrum's contracts, and the program puts
//! transactions into the inbox and forces them out.

mod lab;
use lab::evm::*;
use lab::*;
use serde_json::json;
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;
use zeroize::Zeroizing;

/// Ethereum's price for one unit of gas on these chains, with an eighth more and the smallest tip.
const PRICE: u128 = GWEI / 8 * 9 + GWEI / 50;

/// Arbitrum One and Ethereum, and a program that knows both.
struct Bench {
    arbitrum: Anvil,
    ethereum: Anvil,
    /// The program's source for Ethereum.
    relay: Relay,
    nodes: EvmNodes,
    inbox: Inbox,
    account: EvmAddress,
    payer: EvmAddress,
    time: u64,
}

impl Bench {
    fn new(name: &str) -> Self {
        let folder = folder(name);
        let (arbitrum, ethereum) = (Anvil::start(ARBITRUM_ONE, &folder), Anvil::start(1, &folder));
        let inbox = deploy_inbox(&ethereum);
        let (profile, _) = deploy(&arbitrum);
        let profile = ChainProfile {
            inbox: Some(inbox),
            ..profile
        };
        let mut accounts = Accounts::default();
        let [account, payer] = [[1; 32], [2; 32]].map(|key| accounts.add(Zeroizing::new(key)).unwrap());
        ethereum.give_eth(payer, ONE_ETH);
        let (relay, other) = (Relay::new(ethereum.rpc.clone()), Relay::new(arbitrum.rpc.clone()));
        let nodes = EvmNodes::new(profile, &[&arbitrum.rpc.url, &other.url], accounts).unwrap();
        let mut bench = Self {
            arbitrum,
            ethereum,
            relay,
            nodes: nodes.through_ethereum("http://127.0.0.1:1", payer).unwrap(),
            inbox,
            account,
            payer,
            time: START + HOUR,
        };
        bench.nodes = bench.restarted();
        bench.arbitrum.mine_many(17, bench.time - 16, 1);
        bench
            .ethereum
            .rpc
            .call("anvil_setNextBlockBaseFeePerGas", json!([format!("{GWEI:#x}")]));
        bench.blocks(20);
        bench
    }

    /// A program that has just started.
    fn restarted(&self) -> EvmNodes {
        let mut accounts = Accounts::default();
        for key in [[1; 32], [2; 32]] {
            accounts.add(Zeroizing::new(key)).unwrap();
        }
        let other = Relay::new(self.arbitrum.rpc.clone());
        let (factory, token) = ([7; 20], [8; 20]);
        let profile = ChainProfile {
            inbox: Some(self.inbox),
            ..profile(factory, token)
        };
        let nodes = EvmNodes::new(profile, &[&self.arbitrum.rpc.url, &other.url], accounts).unwrap();
        nodes.through_ethereum(&self.relay.url, self.payer).unwrap()
    }

    /// Lets Ethereum make blocks, one every 12 seconds.
    fn blocks(&mut self, count: u64) {
        self.ethereum.mine_many(count, self.time + 12, 12);
        self.time += 12 * count;
        self.arbitrum.mine(self.time);
    }

    fn look(&mut self) -> Option<EthereumView> {
        let place = Place {
            clock: self.time,
            account: self.account,
            asset: ETH,
            factory: [7; 20],
            escrow: None,
        };
        self.nodes.look(&place).unwrap().ethereum
    }

    /// What the program would do now.
    fn passage(&mut self, raw: &[u8], deposits: &[Word]) -> Option<Passage> {
        self.look();
        self.nodes.passage(raw, deposits).unwrap()
    }

    /// Pays for a step on Ethereum, and gives the hash of the transaction, how it went and the gas that it took.
    fn pay(&mut self, passage: &Passage, gas_limit: u64) -> (Word, bool, u128) {
        let nonce = self.look().unwrap().nonce;
        let order = EthereumOrder {
            passage,
            nonce,
            gas_limit,
            max_fee: 5 * PRICE,
        };
        let signed = self.nodes.sign_on_ethereum(&order).unwrap();
        self.nodes.send_to_ethereum(&signed.raw).unwrap();
        self.nodes.send_to_ethereum(&signed.raw).unwrap();
        self.blocks(1);
        self.nodes.send_to_ethereum(&signed.raw).unwrap();
        let receipt = self
            .ethereum
            .rpc
            .call("eth_getTransactionReceipt", json!([hex(&signed.hash)]));
        let (from, tip) = (
            from_hex(&receipt["from"]),
            quantity(&receipt["effectiveGasPrice"]),
        );
        assert_eq!(from, self.payer);
        let block = self
            .ethereum
            .rpc
            .call("eth_getBlockByNumber", json!([receipt["blockNumber"], false]));
        assert_eq!(tip - quantity(&block["baseFeePerGas"]), 5 * PRICE / 20, "the tip");
        (
            signed.hash,
            receipt["status"] == "0x1",
            quantity(&receipt["gasUsed"]),
        )
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_transaction_goes_through_ethereum() {
    let mut bench = Bench::new("inbox");
    let gas = ChainProfile::ARBITRUM_ONE.gas;
    let view = bench.look().unwrap();
    assert_eq!((view.nonce, view.eth), (0, ONE_ETH));
    assert_eq!(view.time, bench.time - 16 * 12, "the last final block");
    let price = quantity(
        &bench
            .ethereum
            .rpc
            .call("eth_getBlockByNumber", json!(["latest", false]))["baseFeePerGas"],
    );
    assert_eq!(view.gas_price, price / 8 * 9 + GWEI / 50);

    // Somebody else's message is in the inbox already.
    let stranger = [word(&[32]), word(&[2]), format!("04ff{}", "0".repeat(60))];
    bench
        .ethereum
        .send(bench.inbox.inbox, "sendL2Message(bytes)", &stranger);
    bench.time = bench.ethereum.time();

    let raw: Vec<u8> = (0..500).map(|n| (n % 251) as u8).collect();
    let deposit = bench.passage(&raw, &[]).unwrap();
    assert_eq!((deposit.force, deposit.to), (false, bench.inbox.inbox));
    let (hash, good, used) = bench.pay(&deposit, gas.deposit);
    println!("deposit: {used} gas");
    assert!(good && used * 4 < gas.deposit.into());
    assert_eq!(
        messages(&bench.ethereum, &bench.inbox, 0),
        [vec![0xff], raw.clone()]
    );

    // After a restart, the program finds it again. For 7,200 blocks, nothing can be done.
    bench.nodes = bench.restarted();
    assert_eq!(bench.passage(&raw, &[hash]), None);
    bench.blocks(7200);
    assert_eq!(bench.passage(&raw, &[hash]), None);
    let early = bench.ethereum.number();
    bench.blocks(1);
    let force = bench.passage(&raw, &[hash]).unwrap();
    assert_eq!((force.force, force.to), (true, bench.inbox.sequencer_inbox));
    assert_eq!(bench.ethereum.number(), early + 1);
    // Two blocks earlier, the contract refuses it.
    bench.ethereum.rpc.call("anvil_rollback", json!([2]));
    let (_, good, _) = bench.pay(&force, gas.force);
    assert!(!good, "too early");
    assert_eq!(bench.passage(&raw, &[hash]), None);
    bench.blocks(1);
    assert_eq!(bench.passage(&raw, &[hash]), Some(force.clone()));
    let (_, good, used) = bench.pay(&force, gas.force);
    println!("force: {used} gas");
    assert!(good && used * 4 < gas.force.into());
    assert_eq!(
        taken(&bench.ethereum, &bench.inbox),
        2,
        "the other message had to get out, too"
    );

    // Now Arbitrum has it. Only if it is in no block half an hour later, it had no effect and has to go in again.
    assert_eq!(bench.passage(&raw, &[hash]), None);
    bench.blocks(149);
    assert_eq!(bench.passage(&raw, &[hash]), None);
    bench.blocks(1);
    assert_eq!(bench.passage(&raw, &[hash]), Some(deposit.clone()));
    let (again, _, _) = bench.pay(&deposit, gas.deposit);
    assert_eq!(bench.passage(&raw, &[hash, again]), None);
    assert_eq!(bench.look().unwrap().nonce, 4);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn nobody_pays_for_a_way_out_that_is_still_closed() {
    // Ethereum's blocks come faster than usual. After 7,200 of them, a version of the contract that counts the seconds,
    // too, still refuses to let the transaction out.
    let mut bench = Bench::new("fast");
    let raw = [4; 300];
    let deposit = bench.passage(&raw, &[]).unwrap();
    let (hash, _, _) = bench.pay(&deposit, 600_000);
    let put_in = bench.time;
    let fast = |bench: &mut Bench, blocks: u64, seconds: u64| {
        bench.ethereum.mine_many(blocks, bench.time + seconds, seconds);
        bench.time += blocks * seconds;
        bench.arbitrum.mine(bench.time);
    };
    fast(&mut bench, 8000, 10);
    assert_eq!(bench.passage(&raw, &[hash]), None);
    // When Anvil tries a call, its clock runs on, so this stops a minute before.
    let left = put_in + 24 * HOUR - MINUTE - bench.time;
    fast(&mut bench, left, 1);
    assert_eq!(bench.passage(&raw, &[hash]), None);
    fast(&mut bench, MINUTE + 1, 1);
    let force = bench.passage(&raw, &[hash]).unwrap();
    assert!(force.force && bench.pay(&force, 1_000_000).1);
    // While somebody else forces it out, it is not there any more.
    assert_eq!(bench.passage(&raw, &[hash]), None);

    // A source that cannot tell is no reason to pay.
    bench.nodes = bench.restarted();
    let (again, _, _) = bench.pay(&deposit, 600_000);
    bench.blocks(7201);
    bench.relay.change(|method, parameters, answer| {
        let from = &parameters[0]["from"];
        if method == "eth_call" && from.is_string() {
            *answer = json!({"id": 0, "error": {"code": -32000, "message": "busy"}});
        }
        true
    });
    bench.look();
    let error = bench.nodes.passage(&raw, &[hash, again]).unwrap_err();
    assert!(error.0.contains("busy"), "{error}");
    bench.relay.honest();
    assert!(bench.passage(&raw, &[hash, again]).unwrap().force);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn what_did_not_get_into_the_inbox_goes_in_again() {
    let mut bench = Bench::new("again");
    let raw = [5; 300];
    let deposit = bench.passage(&raw, &[]).unwrap();
    // It runs out of gas.
    let (failed, good, _) = bench.pay(&deposit, 60_000);
    assert!(!good);
    assert_eq!(bench.passage(&raw, &[failed]), Some(deposit.clone()));
    // Nobody has ever seen this one.
    assert_eq!(bench.passage(&raw, &[failed, [9; 32]]), Some(deposit.clone()));
    // Ethereum undoes the block with the next one.
    let (undone, good, _) = bench.pay(&deposit, 600_000);
    assert!(good);
    assert_eq!(bench.passage(&raw, &[failed, undone]), None);
    bench.ethereum.rpc.call("anvil_rollback", json!([1]));
    assert_eq!(bench.passage(&raw, &[failed, undone]), Some(deposit));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn the_first_of_several_messages_goes_first() {
    // Arbitrum works, but it has taken only the first of two messages with the same transaction.
    let mut bench = Bench::new("several");
    let raw = [6; 300];
    let deposit = bench.passage(&raw, &[]).unwrap();
    let hashes = [(); 2].map(|()| bench.pay(&deposit, 600_000).0);
    let take = |bench: &mut Bench, count: u8| {
        bench
            .ethereum
            .send(bench.inbox.sequencer_inbox, "take(uint256)", &[word(&[count])]);
        bench.time = bench.ethereum.time();
    };
    bench.blocks(7201);
    let first = bench.passage(&raw, &hashes).unwrap();
    // Only this event of this contract counts. Others in the same transaction can look like it.
    let bridge = hex(&bench.inbox.bridge);
    bench.relay.change(move |method, _, answer| {
        if method == "eth_getTransactionReceipt" {
            let events = answer["result"]["logs"].as_array_mut().unwrap();
            let mut other = events
                .iter()
                .find(|event| event["address"] == *bridge)
                .unwrap()
                .clone();
            other["topics"][1] = json!(format!("0x{}", word(&[99])));
            let mut another = other.clone();
            other["address"] = json!(hex(&[0x77; 20]));
            another["topics"][0] = json!(hex(&[0x77; 32]));
            events.splice(0..0, [other, another]);
        }
        true
    });
    assert_eq!(bench.passage(&raw, &hashes), Some(first.clone()));
    bench.relay.honest();
    take(&mut bench, 1);
    let second = bench.passage(&raw, &hashes).unwrap();
    assert!(first.force && second.force);
    assert_eq!(
        (first.data[35], second.data[35]),
        (1, 2),
        "how many messages it forces out"
    );
    take(&mut bench, 2);
    assert_eq!(bench.passage(&raw, &hashes), None);
    bench.blocks(150);
    assert_eq!(bench.passage(&raw, &hashes), Some(deposit));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_source_for_ethereum_that_fails_does_not_stop_the_swap() {
    let mut bench = Bench::new("without");
    assert!(bench.look().is_some());
    let fails = |bench: &mut Bench, why: &str| {
        assert_eq!(bench.look(), None, "{why}");
        let problems = bench.nodes.problems();
        assert!(
            problems.len() == 1 && problems[0].contains(why),
            "{why}: {problems:?}"
        );
        assert!(problems[0].starts_with(&bench.relay.url));
    };
    bench.relay.change(|_, _, _| false);
    fails(&mut bench, "");
    assert!(bench.nodes.passage(&[1], &[]).is_err());
    assert!(bench.nodes.send_to_ethereum(&[1]).is_err());
    bench.relay.change(|method, _, answer| {
        if method == "eth_chainId" {
            answer["result"] = "0xa4b1".into();
        }
        true
    });
    fails(&mut bench, "not 1");
    // A clock that is right cannot be behind Ethereum's last final block.
    bench.relay.honest();
    let time = bench.time;
    bench.time -= 16 * 12 + 600;
    assert!(bench.look().is_some());
    bench.time -= 1;
    fails(&mut bench, "later than the clock");
    bench.time = time;
    // The contracts of the inbox are not there. Then nobody may pay for a call that does nothing.
    bench.inbox.sequencer_inbox = [0x55; 20];
    bench.nodes = bench.restarted();
    assert!(bench.look().is_some());
    let error = bench.nodes.passage(&[1], &[]).unwrap_err();
    assert!(error.0.contains("do not answer"), "{error}");
}
