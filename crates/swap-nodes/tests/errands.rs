// SPDX-License-Identifier: BSD-3-Clause
//! What the user does with the accounts apart from the swaps, on Anvil.

mod lab;
use lab::evm::*;
use lab::*;
use serde_json::{Value, json};
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;
use zeroize::Zeroizing;

const HOME: EvmAddress = [0x0e; 20];

struct Bench {
    arbitrum: Anvil,
    ethereum: Anvil,
    relay: Relay,
    nodes: EvmNodes,
    token: EvmAddress,
    account: EvmAddress,
}

impl Bench {
    fn new(name: &str) -> Self {
        let folder = folder(name);
        let (arbitrum, ethereum) = (Anvil::start(ARBITRUM_ONE, &folder), Anvil::start(1, &folder));
        let (profile, token) = deploy(&arbitrum);
        let profile = ChainProfile {
            inbox: Some(deploy_inbox(&ethereum)),
            ..profile
        };
        let mut accounts = Accounts::default();
        let account = accounts.add(Zeroizing::new([7; 32])).unwrap();
        for chain in [&arbitrum, &ethereum] {
            chain.give_eth(account, ONE_ETH);
            chain.mine_many(20, START + 1000, 1);
        }
        let relay = Relay::new(arbitrum.rpc.clone());
        let nodes = EvmNodes::new(profile, &[&arbitrum.rpc.url, &relay.url], accounts).unwrap();
        Self {
            nodes: nodes.through_ethereum(&ethereum.rpc.url, account).unwrap(),
            arbitrum,
            ethereum,
            relay,
            token,
            account,
        }
    }

    fn errand(&self, task: Task) -> Errand {
        Errand {
            account: self.account,
            on_ethereum: false,
            task,
        }
    }

    /// Does an errand from the beginning to the end, and says whether it has worked and how much gas it took.
    fn does(&mut self, errand: &Errand, eth: u128) -> (bool, u128) {
        let gas_limit = self.nodes.errand_gas(errand).unwrap();
        self.does_with(errand, eth, gas_limit)
    }

    fn does_with(&mut self, errand: &Errand, eth: u128, gas_limit: u64) -> (bool, u128) {
        let on_ethereum = errand.on_ethereum;
        let before = self.nodes.account(&self.account, on_ethereum).unwrap();
        assert_eq!(before.nonce, before.final_nonce);
        let order = ErrandOrder {
            errand,
            eth,
            nonce: before.nonce,
            gas_limit,
            max_fee: 5 * before.gas_price,
        };
        let signed = self.nodes.sign_errand(&order).unwrap();
        let chain = if on_ethereum {
            &self.ethereum
        } else {
            &self.arbitrum
        };
        for _ in 0..2 {
            if on_ethereum {
                self.nodes.send_to_ethereum(&signed.raw).unwrap();
            } else {
                self.nodes.send(&signed.raw).unwrap();
            }
        }
        chain.mine(chain.time() + 1);
        let now = self.nodes.account(&self.account, on_ethereum).unwrap();
        assert_eq!((now.nonce, now.final_nonce), (before.nonce + 1, before.nonce));
        chain.mine_many(16, chain.time() + 1, 1);
        let now = self.nodes.account(&self.account, on_ethereum).unwrap();
        assert_eq!(now.final_nonce, before.nonce + 1);
        let receipt = chain
            .rpc
            .call("eth_getTransactionReceipt", json!([hex(&signed.hash)]));
        let worked = receipt["status"] == "0x1";
        // The transactions that never ran do not matter.
        let hashes = [[1; 32], signed.hash, [2; 32]];
        assert_eq!(self.nodes.errand_worked(errand, &hashes), Ok(worked));
        (worked, quantity(&receipt["gasUsed"]))
    }

    /// Why an errand cannot work.
    fn refused(&mut self, errand: &Errand) -> String {
        self.nodes.errand_gas(errand).unwrap_err().0
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn errands_do_what_they_should() {
    let mut bench = Bench::new("errands");
    let (token, account) = (bench.token, bench.account);
    let mint = bench.errand(Task::Mint { token, amount: 1000 });
    assert!(bench.does(&mint, 0).0);
    let send = bench.errand(Task::SendToken {
        token,
        to: HOME,
        amount: 300,
    });
    assert!(bench.does(&send, 0).0);
    let eth = bench.errand(Task::SendEth {
        to: HOME,
        amount: Some(5),
    });
    assert_eq!(bench.does(&eth, 5), (true, 21_000));
    let all = bench.nodes.balances(&account, &[token, ETH]).unwrap();
    assert_eq!(all.assets, [700, all.eth]);
    assert!(all.eth < ONE_ETH && all.eth > ONE_ETH / 100 * 99);
    let home = bench.nodes.balances(&HOME, &[ETH, token]).unwrap();
    assert_eq!((home.eth, home.assets), (5, vec![5, 300]));

    // ETH on Ethereum
    let there = Errand {
        on_ethereum: true,
        ..eth
    };
    assert_eq!(bench.nodes.errand_gas(&there), Ok(21_000 / 2 * 3));
    assert!(bench.does(&there, 6).0);
    assert_eq!(bench.ethereum.eth(HOME), 6);
    assert_eq!(bench.arbitrum.eth(HOME), 5);

    // It fails between the check and the block. The token has stopped, or the gas is not enough.
    bench.arbitrum.send(token, "pause(bool)", &[word(&[1])]);
    bench.arbitrum.mine_many(16, bench.arbitrum.time() + 1, 1);
    assert!(!bench.does_with(&send, 0, 100_000).0);
    // Another program has used the account, and no transaction of this errand ever ran.
    assert_eq!(bench.nodes.errand_worked(&send, &[[1; 32], [2; 32]]), Ok(false));
    bench.relay.change(|_, _, _| false);
    let error = bench.nodes.errand_worked(&send, &[[1; 32]]).unwrap_err();
    assert!(
        error.0.contains("nobody tells"),
        "one source alone may be behind: {error}"
    );
    let there = bench.nodes.errand_worked(&there, &[[1; 32]]);
    assert_eq!(there, Ok(false), "there is only one source for Ethereum");
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn two_sources_must_say_whether_an_errand_has_worked() {
    let bench = Bench::new("two-say");
    let errand = bench.errand(Task::Create { code: Vec::new() });
    let receipt = bench
        .arbitrum
        .transact(json!({"from": DEPLOYER, "to": hex(&HOME)}));
    let hash: Word = from_hex(&receipt["transactionHash"]).try_into().unwrap();
    // Three sources for the same chain. Two of them can lie.
    let third = Relay::new(bench.arbitrum.rpc.clone());
    let [one, two, honest] = [&bench.relay.url, &third.url, &bench.arbitrum.rpc.url];
    let ask = |urls: &[&str]| {
        let mut nodes = EvmNodes::new(*bench.nodes.profile(), urls, Accounts::default()).unwrap();
        let answer = nodes.errand_worked(&errand, &[[1; 32], hash]);
        answer.map_err(|error| assert!(error.0.contains("nobody tells"), "{error}"))
    };
    let says = |relay: &Relay, status: Value| {
        relay.change(move |_, parameters, answer| {
            if parameters[0] == hex(&hash) {
                answer["result"]["status"] = status.clone();
            }
            true
        });
    };
    assert_eq!(ask(&[one, two, honest]), Ok(true));
    let (failed, in_no_block) = (json!("0x0"), Value::Null);
    for lie in [&failed, &in_no_block] {
        third.honest();
        says(&bench.relay, lie.clone());
        assert_eq!(ask(&[one, two, honest]), Ok(true), "two against one: {lie}");
        assert_eq!(ask(&[one, honest]), Err(()), "one against one: {lie}");
        assert_eq!(ask(&[honest, one]), Err(()), "in the other order: {lie}");
        says(&third, lie.clone());
        assert_eq!(
            ask(&[one, honest, two]),
            Ok(false),
            "two lie in the same way: {lie}"
        );
    }
    // Two say that it has not worked, but for different reasons. So one of them is wrong.
    says(&bench.relay, failed);
    assert_eq!(ask(&[one, two, honest]), Err(()));
    third.change(|_, _, _| false);
    assert_eq!(ask(&[one, two, honest]), Err(()));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn what_cannot_work_is_refused_before_it_costs_anything() {
    let mut bench = Bench::new("refused");
    let (token, account) = (bench.token, bench.account);
    let to_nobody = Task::SendEth {
        to: ETH,
        amount: Some(1),
    };
    let more = Task::SendToken {
        token,
        to: HOME,
        amount: 1,
    };
    let no_token = Task::SendToken {
        token: [9; 20],
        to: HOME,
        amount: 1,
    };
    let too_much = Task::SendEth {
        to: HOME,
        amount: Some(2 * ONE_ETH),
    };
    for (task, reason) in [
        (to_nobody, "nobody has the address 0"),
        (more, "revert"),
        (
            no_token,
            "there is no contract at 0x0909090909090909090909090909090909090909",
        ),
        (too_much, "nsufficient"),
    ] {
        let errand = bench.errand(task);
        let said = bench.refused(&errand);
        assert!(said.contains(reason), "{said}");
    }
    let mut mint = bench.errand(Task::Mint { token, amount: 1 });
    mint.on_ethereum = true;
    assert_eq!(bench.refused(&mint), "only ETH can be sent on Ethereum");
    assert_eq!(bench.nodes.account(&account, false).unwrap().nonce, 0);

    // One source that fails is no obstacle.
    mint.on_ethereum = false;
    let gas = bench.nodes.errand_gas(&mint).unwrap();
    bench.relay.change(|method, _, _| method != "eth_estimateGas");
    assert_eq!(bench.nodes.errand_gas(&mint), Ok(gas));
    // The most counts, whichever source says it.
    for (estimate, expected) in [("0xf4240", 1_500_000), ("0x5208", gas)] {
        bench.relay.change(move |method, _, answer| {
            if method == "eth_estimateGas" {
                answer["result"] = estimate.into();
            }
            true
        });
        assert_eq!(bench.nodes.errand_gas(&mint), Ok(expected), "{estimate}");
    }
}
