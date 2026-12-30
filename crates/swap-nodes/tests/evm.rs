// SPDX-License-Identifier: BSD-3-Clause
//! The EVM side with real nodes: Anvil runs this project's contracts, and the program reads and calls them.

mod lab;
use lab::evm::*;
use lab::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;
use zeroize::Zeroizing;

const AMOUNT: u128 = 40_000;
const FEE: u128 = 10 * GWEI;

/// One escrow on a chain, with everything that both sides know. No OMB are involved here.
struct Bench {
    chain: Anvil,
    /// A second and a third source.
    relays: [Relay; 2],
    nodes: EvmNodes,
    profile: ChainProfile,
    token: EvmAddress,
    terms: EscrowTerms,
    secrets: [SpendShare; 2],
    time: u64,
    /// The most gas that each kind of call has used.
    gas: BTreeMap<String, u128>,
}

const KEYS: [Word; 2] = [[0xb1; 32], [0x5e; 32]];

fn accounts() -> (Accounts, [EvmAddress; 2]) {
    let mut accounts = Accounts::default();
    let addresses = KEYS.map(|key| accounts.add(Zeroizing::new(key)).unwrap());
    (accounts, addresses)
}

impl Bench {
    fn new(name: &str, with_token: bool) -> Self {
        let chain = Anvil::start(ARBITRUM_ONE, &folder(name));
        let (profile, token) = deploy(&chain);
        let (_, [buyer, seller]) = accounts();
        for account in [buyer, seller] {
            chain.give_eth(account, ONE_ETH);
        }
        chain.send(
            token,
            "mint(address,uint256)",
            &[word(&buyer), word(&AMOUNT.to_be_bytes())],
        );
        let relays = [(); 2].map(|()| Relay::new(chain.rpc.clone()));
        let sources = [&*chain.rpc.url, &relays[0].url];
        let mut nodes = EvmNodes::new(profile, &sources, Accounts::default()).unwrap();
        for key in KEYS {
            nodes.accounts().add(Zeroizing::new(key)).unwrap();
        }
        let secrets = [(); 2].map(|()| SpendShare::generate().unwrap());
        let deal = Deal {
            network: Network::Regtest,
            omb_amount: 5,
            omb_confirmations: 20,
            chain_id: ARBITRUM_ONE,
            factory: profile.factory.unwrap(),
            asset: if with_token { token } else { ETH },
            asset_amount: AMOUNT,
            buyer,
            seller,
            t1_seconds: T1_SECONDS,
            t2_seconds: T2_SECONDS,
            buyer_nonce: [3; 32],
            seller_nonce: [4; 32],
        };
        let terms = EscrowTerms::new(&deal, &secrets[0].public(), &secrets[1].public()).unwrap();
        let time = START + HOUR;
        chain.mine_many(20, time - 19, 1);
        Self {
            chain,
            relays,
            nodes,
            profile,
            token,
            terms,
            secrets,
            time,
            gas: BTreeMap::new(),
        }
    }

    fn factory(&self) -> EvmAddress {
        self.profile.factory.unwrap()
    }

    fn escrow(&self) -> EvmAddress {
        self.terms.escrow(&self.factory())
    }

    /// A program that has just started and knows nothing. It uses Anvil itself, and as many relays as it should.
    fn restarted(&self, relays: usize) -> EvmNodes {
        let mut sources = vec![self.chain.rpc.url.as_str()];
        sources.extend(self.relays[..relays].iter().map(|relay| relay.url.as_str()));
        EvmNodes::new(self.profile, &sources, accounts().0).unwrap()
    }

    fn look_with(&self, nodes: &mut EvmNodes, role: Role) -> Result<EvmView, NoAnswer> {
        nodes.look(&Place {
            clock: self.time,
            account: if role == Role::Buyer {
                self.terms.buyer
            } else {
                self.terms.seller
            },
            asset: self.terms.asset,
            factory: self.factory(),
            escrow: Some((self.escrow(), &self.terms)),
        })
    }

    fn look(&mut self, role: Role) -> EvmView {
        let new = self.restarted(1);
        let mut nodes = std::mem::replace(&mut self.nodes, new);
        let view = self.look_with(&mut nodes, role).unwrap();
        // A program that has seen everything from the beginning and one that has just started see the same.
        assert_eq!(self.look_with(&mut self.restarted(2), role), Ok(view.clone()));
        self.nodes = nodes;
        view
    }

    /// Signs a transaction of one side.
    fn sign(&mut self, role: Role, call: Call, nonce: u64) -> Signed {
        let (account, secret) = match role {
            Role::Buyer => (self.terms.buyer, &self.secrets[0]),
            Role::Seller => (self.terms.seller, &self.secrets[1]),
        };
        let order = Order {
            call,
            chain_id: ARBITRUM_ONE,
            account,
            nonce,
            factory: self.profile.factory.unwrap(),
            escrow: self.terms.escrow(&self.profile.factory.unwrap()),
            terms: &self.terms,
            open_between: (self.time, self.time + 100),
            secret: matches!(call, Call::Claim | Call::Refund).then_some(secret),
            gas_limit: 2_000_000,
            max_fee: FEE,
        };
        self.nodes.sign(&order).unwrap()
    }

    /// Lets one side do something, in a block 10 seconds later.
    fn act(&mut self, role: Role, call: Call) {
        assert!(self.works(role, call), "{call} fails");
    }

    /// The same, but it may have no effect.
    fn works(&mut self, role: Role, call: Call) -> bool {
        let nonce = self.look(role).nonce;
        let signed = self.sign(role, call, nonce);
        self.nodes.send(&signed.raw).unwrap();
        self.nodes.send(&signed.raw).unwrap(); // the node knows it already, and that is no error
        self.time += 10;
        self.chain.mine(self.time);
        self.nodes.send(&signed.raw).unwrap(); // now it is too late for it, and that is no error either
        assert_eq!(self.look(role).nonce, nonce + 1);
        let receipt = self
            .chain
            .rpc
            .call("eth_getTransactionReceipt", json!([hex(&signed.hash)]));
        let gas = self.gas.entry(call.to_string()).or_default();
        *gas = quantity(&receipt["gasUsed"]).max(*gas);
        receipt["status"] == "0x1"
    }

    /// Makes everything final.
    fn finalize(&mut self) {
        self.pass(17);
    }

    /// Lets some time pass, and makes the newest block final.
    fn pass(&mut self, seconds: u64) {
        self.chain.mine_many(17, self.time + seconds - 16, 1);
        self.time += seconds;
    }

    /// Checks both snapshots, without their times. Everything has the same meaning for ETH and for a token.
    fn expect(&mut self, latest: &Snapshot, fixed: &Snapshot) {
        let view = self.look(Role::Buyer);
        let (now, clock) = (view.latest.time, view.fixed.time);
        assert_eq!(
            (now, clock),
            (self.time, self.chain.time_of(self.chain.number() - 16))
        );
        assert_eq!(
            view.latest,
            Snapshot {
                time: now,
                ..latest.clone()
            }
        );
        assert_eq!(
            view.fixed,
            Snapshot {
                time: clock,
                ..fixed.clone()
            }
        );
        assert_eq!(view.alive, Some(true));
    }

    /// An escrow that is open, as every source must show it.
    fn open(&self, opened_at: u64) -> Snapshot {
        Snapshot {
            state: EscrowState::Open,
            opened_at,
            turn: Some(Role::Buyer),
            balance: AMOUNT,
            opening: Some((self.escrow(), self.terms.clone())),
            ..NOTHING
        }
    }
}

const NOTHING: Snapshot = Snapshot {
    time: 0,
    state: EscrowState::None,
    opened_at: 0,
    turn: None,
    balance: 0,
    opening: None,
    secret: None,
    paid_out: false,
    factory: true,
};

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn every_step_of_a_swap_is_read_from_the_chain() {
    for with_token in [false, true] {
        let mut bench = Bench::new(&format!("steps-{with_token}"), with_token);
        let (buyer, seller) = (Role::Buyer, Role::Seller);
        bench.expect(&NOTHING, &NOTHING);
        let view = bench.look(buyer);
        let asset = if with_token { AMOUNT } else { ONE_ETH };
        assert_eq!(
            (view.nonce, view.eth, view.asset, view.allowance),
            (0, ONE_ETH, asset, 0)
        );
        assert_eq!(
            (view.chain_id, view.data_gas, view.ethereum),
            (ARBITRUM_ONE, 0, None)
        );
        if with_token {
            bench.act(buyer, Call::Approve(AMOUNT + 1));
            assert_eq!(bench.look(buyer).allowance, AMOUNT + 1);
            assert_eq!(bench.look(seller).allowance, 0);
        }

        bench.act(buyer, Call::Open);
        let open = bench.open(bench.time);
        bench.expect(&open, &NOTHING);
        bench.finalize();
        bench.expect(&open, &open);
        if with_token {
            let view = bench.look(buyer);
            assert_eq!((view.asset, view.allowance), (0, 1));
        }

        // The buyer confirms the payment, and the seller takes it.
        bench.act(buyer, Call::Ready);
        let ready = Snapshot {
            state: EscrowState::Ready,
            turn: Some(seller),
            ..open.clone()
        };
        bench.expect(&ready, &open);
        bench.finalize();
        bench.expect(&ready, &ready);
        bench.act(seller, Call::Claim);
        let claimed = Snapshot {
            state: EscrowState::Claimed,
            turn: None,
            balance: 0,
            secret: Some(*bench.secrets[1].to_evm_word()),
            paid_out: true,
            ..open.clone()
        };
        bench.expect(&claimed, &ready);
        bench.finalize();
        bench.expect(&claimed, &claimed);
        let view = bench.look(seller);
        if with_token {
            assert_eq!(view.asset, AMOUNT);
        }
        // Somebody can send something there later. That changes nothing.
        bench.chain.give_eth(bench.escrow(), 7);
        bench.chain.send(
            bench.token,
            "mint(address,uint256)",
            &[word(&bench.escrow()), word(&[7])],
        );
        bench.time += 1;
        bench.finalize();
        let claimed = Snapshot {
            balance: 7,
            ..claimed
        };
        bench.expect(&claimed, &claimed);

        // No transaction of the program comes near its limit.
        let limits = bench.profile.gas;
        for (call, gas) in &bench.gas {
            let limit = match call.as_str() {
                "approve" => limits.approve,
                "open" => limits.open,
                "ready" => limits.ready,
                "claim" => limits.take,
                other => panic!("{other}"),
            };
            println!("{call}: {gas} gas, limit {limit}");
            assert!(gas * 4 < u128::from(limit), "{call} needs {gas} gas");
        }
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn the_buyer_has_the_last_turn() {
    // The buyer has confirmed the payment, and the seller never claims.
    let mut bench = Bench::new("last-turn", false);
    bench.act(Role::Buyer, Call::Open);
    let opened_at = bench.time;
    bench.act(Role::Buyer, Call::Ready);
    bench.pass(56 * HOUR + 16); // the final block is 16 seconds old
    let ready = Snapshot {
        state: EscrowState::Ready,
        ..bench.open(opened_at)
    };
    bench.expect(&ready, &ready);
    bench.act(Role::Buyer, Call::Refund);
    let refunded = Snapshot {
        state: EscrowState::Refunded,
        turn: None,
        balance: 0,
        secret: Some(*bench.secrets[0].to_evm_word()),
        paid_out: true,
        ..ready.clone()
    };
    bench.expect(&refunded, &ready);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_payment_that_fails_goes_out_later() {
    let mut bench = Bench::new("payout", true);
    let (buyer, seller) = (Role::Buyer, Role::Seller);
    bench.act(buyer, Call::Approve(AMOUNT));
    bench.act(buyer, Call::Open);
    let open = bench.open(bench.time);
    // From T1 on, it is the seller's turn, and from T2 on the buyer's.
    bench.pass(30 * HOUR + 16);
    let late = Snapshot {
        turn: Some(seller),
        ..open.clone()
    };
    bench.expect(&late, &late);
    bench.pass(26 * HOUR);
    bench.expect(&open, &open);

    bench.chain.send(bench.token, "pause(bool)", &[word(&[1])]);
    bench.time = bench.chain.time();
    bench.act(buyer, Call::Refund);
    let refunded = Snapshot {
        state: EscrowState::Refunded,
        turn: None,
        secret: Some(*bench.secrets[0].to_evm_word()),
        ..open.clone()
    };
    bench.expect(&refunded, &open);
    assert!(!bench.works(buyer, Call::Payout), "the token is still paused");
    bench.finalize();
    bench.expect(&refunded, &refunded);

    // Now the token works again, but it has frozen the buyer's account.
    bench.chain.send(bench.token, "pause(bool)", &[word(&[0])]);
    bench.chain.send(
        bench.token,
        "freeze(address,bool)",
        &[word(&bench.terms.buyer), word(&[1])],
    );
    bench.time = bench.chain.time();
    assert!(!bench.works(buyer, Call::Payout));
    bench.expect(&refunded, &refunded);
    let other = [0x0a; 20];
    bench.act(buyer, Call::PayoutTo(other));
    let paid = Snapshot {
        balance: 0,
        paid_out: true,
        ..refunded.clone()
    };
    bench.expect(&paid, &refunded);
    bench.finalize();
    bench.expect(&paid, &paid);
    assert_eq!(bench.chain.tokens(bench.token, other), AMOUNT);
    for call in ["refund", "payout", "payoutTo"] {
        println!("{call}: {} gas", bench.gas[call]);
        assert!(bench.gas[call] * 4 < 1_500_000);
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn the_secret_shows_even_if_the_issuer_takes_the_payment_away() {
    // The issuers of some tokens can do that. The seller's claim then pays nothing, but it publishes `b` all the same,
    // and the buyer needs that for the OMB.
    let mut bench = Bench::new("taken", true);
    bench.act(Role::Buyer, Call::Approve(AMOUNT));
    bench.act(Role::Buyer, Call::Open);
    let open = bench.open(bench.time);
    bench.act(Role::Buyer, Call::Ready);
    bench.chain.take_away(bench.token, bench.escrow());
    bench.act(Role::Seller, Call::Claim);
    let claimed = Snapshot {
        state: EscrowState::Claimed,
        turn: None,
        balance: 0,
        secret: Some(*bench.secrets[1].to_evm_word()),
        ..open
    };
    bench.finalize();
    bench.expect(&claimed, &claimed);
    // If the issuer gives it back, the seller can still get it.
    let arguments = [word(&bench.escrow()), word(&AMOUNT.to_be_bytes())];
    bench.chain.send(bench.token, "mint(address,uint256)", &arguments);
    bench.time = bench.chain.time();
    bench.act(Role::Seller, Call::Payout);
    let paid = Snapshot {
        paid_out: true,
        ..claimed
    };
    bench.finalize();
    bench.expect(&paid, &paid);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_seller_learns_whether_the_escrow_can_pay() {
    let mut bench = Bench::new("payable", true);
    let (buyer, seller) = (Role::Buyer, Role::Seller);
    assert!(bench.look(seller).payable, "there is no escrow yet");
    bench.act(buyer, Call::Approve(AMOUNT));
    bench.act(buyer, Call::Open);
    let send = |bench: &mut Bench, signature: &str, arguments: &[String]| {
        bench.chain.send(bench.token, signature, arguments);
        bench.time = bench.chain.time();
    };
    let (escrow, own) = (word(&bench.escrow()), word(&bench.terms.seller));
    for _ in 0..2 {
        assert!(bench.look(seller).payable);
        for (signature, what) in [
            ("pause(bool)", vec![]),
            ("freeze(address,bool)", vec![escrow.clone()]),
        ] {
            let with = |on: u8| [what.clone(), vec![word(&[on])]].concat();
            send(&mut bench, signature, &with(1));
            assert!(!bench.look(seller).payable, "{signature}");
            // The buyer does not need to know that, so nobody asks for it.
            assert!(bench.look(buyer).payable, "{signature}");
            send(&mut bench, signature, &with(0));
            assert!(bench.look(seller).payable, "{signature}");
        }
        // If only the seller's own account is frozen, the payment can still go to another one.
        send(&mut bench, "freeze(address,bool)", &[own.clone(), word(&[1])]);
        assert!(bench.look(seller).payable);
        send(&mut bench, "freeze(address,bool)", &[own.clone(), word(&[0])]);
        if bench.look(seller).latest.state == EscrowState::Open {
            bench.act(buyer, Call::Ready);
        }
    }

    // Two sources must show that it works. The third one may say something else, or give no answer to this.
    let refuses = |relay: &Relay, message: &'static str| {
        relay.change(move |method, parameters, answer| {
            if method == "eth_call" && parameters[0]["from"].is_string() {
                *answer = json!({"id": 0, "error": {"code": -32000, "message": message}});
            }
            true
        });
    };
    let (mut two, mut three) = (bench.restarted(1), bench.restarted(2));
    let mut payable = |bench: &mut Bench| {
        let [two, three] = [&mut two, &mut three].map(|nodes| {
            let view = bench.look_with(nodes, seller).unwrap();
            (view.payable, nodes.problems().join(" "))
        });
        assert_eq!(two.1.is_empty(), three.1.is_empty());
        (two.0, three.0, two.1)
    };
    assert_eq!(payable(&mut bench), (true, true, String::new()));
    refuses(&bench.relays[0], "execution reverted");
    assert_eq!(payable(&mut bench), (false, true, String::new()));
    refuses(&bench.relays[0], "too busy");
    let (with_two, with_three, problems) = payable(&mut bench);
    assert!(!with_two && with_three && problems.contains("too busy"));
    refuses(&bench.relays[0], "VM Exception: revert");
    refuses(&bench.relays[1], "too busy");
    assert!(!bench.look_with(&mut bench.restarted(2), seller).unwrap().payable);
    for relay in &bench.relays {
        relay.honest();
    }

    // Nothing is left that the escrow could pay.
    bench.chain.take_away(bench.token, bench.escrow());
    assert!(!bench.look(seller).payable);
    // After the claim, this question is over.
    bench.act(seller, Call::Claim);
    assert!(bench.look(seller).payable);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn some_tokens_say_nothing_and_some_say_no() {
    // USDT gives back nothing, and other tokens give back 0 when others would refuse.
    let chain = Anvil::start(ARBITRUM_ONE, &folder("say"));
    let (profile, _) = deploy(&chain);
    let relay = Relay::new(chain.rpc.clone());
    let (_, [buyer, seller]) = accounts();
    let [silent, polite] = ["Usdt", "PoliteToken"].map(|name| {
        let file = format!("Tokens.sol/{name}.json");
        chain.deploy(&file, "")
    });
    chain.mine_many(20, START + 100, 1);
    for (token, frozen) in [(silent, false), (polite, false), (silent, true), (polite, true)] {
        let mut terms = EscrowTerms {
            buyer,
            seller,
            asset: token,
            amount: AMOUNT,
            buyer_key: [1; 32],
            seller_key: [2; 32],
            t1: 10,
            t2: 20,
            deal_id: [3; 32],
        };
        terms.deal_id[0] = frozen.into();
        let escrow = terms.escrow(&profile.factory.unwrap());
        chain.give_eth(buyer, ONE_ETH);
        chain.send(
            token,
            "mint(address,uint256)",
            &[word(&buyer), word(&AMOUNT.to_be_bytes())],
        );
        let sources = [&*chain.rpc.url, &relay.url];
        let mut nodes = EvmNodes::new(profile, &sources, accounts().0).unwrap();
        let place = Place {
            clock: chain.time(),
            account: seller,
            asset: token,
            factory: profile.factory.unwrap(),
            escrow: Some((escrow, &terms)),
        };
        for call in [Call::Approve(AMOUNT), Call::Open] {
            let nonce = nodes
                .look(&Place {
                    account: buyer,
                    ..place
                })
                .unwrap()
                .nonce;
            let order = Order {
                call,
                chain_id: ARBITRUM_ONE,
                account: buyer,
                nonce,
                factory: place.factory,
                escrow,
                terms: &terms,
                open_between: (0, u64::MAX),
                secret: None,
                gas_limit: 2_000_000,
                max_fee: FEE,
            };
            let signed = nodes.sign(&order).unwrap();
            nodes.send(&signed.raw).unwrap();
            chain.mine(chain.time() + 1);
        }
        chain.send(token, "pause(bool)", &[word(&[frozen.into()])]);
        let view = nodes
            .look(&Place {
                clock: chain.time(),
                ..place
            })
            .unwrap();
        assert_eq!(
            (view.latest.state, view.latest.balance),
            (EscrowState::Open, AMOUNT)
        );
        assert_eq!(view.payable, !frozen);
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_factory_that_is_not_there_is_noticed() {
    let mut bench = Bench::new("factory", false);
    let mut nodes = bench.restarted(1);
    let look = |nodes: &mut EvmNodes, bench: &Bench, factory| {
        let place = Place {
            clock: bench.time,
            account: bench.terms.buyer,
            asset: ETH,
            factory,
            escrow: None,
        };
        let view = nodes.look(&place).ok()?;
        Some((view.latest.factory, view.fixed.factory))
    };
    assert_eq!(look(&mut nodes, &bench, bench.factory()), Some((true, true)));
    // Nothing is there, or something that is no factory.
    for other in [[0x99; 20], bench.escrow()] {
        assert_eq!(look(&mut nodes, &bench, other), Some((false, false)));
    }
    assert_eq!(look(&mut nodes, &bench, bench.token), None);
    // The same code at another address still makes copies of the first one's escrow.
    let (copy, code) = ([0x77; 20], json!([hex(&bench.factory()), "latest"]));
    let code = bench.chain.rpc.call("eth_getCode", code);
    bench.chain.rpc.call("anvil_setCode", json!([hex(&copy), code]));
    assert_eq!(look(&mut nodes, &bench, copy), Some((false, false)));
    // It counts only when nobody can undo it any more.
    let new = bench.chain.deploy("EscrowFactory.sol/EscrowFactory.json", "");
    bench.time = bench.chain.time();
    assert_eq!(look(&mut nodes, &bench, new), Some((true, false)));
    bench.finalize();
    assert_eq!(look(&mut nodes, &bench, new), Some((true, true)));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn the_secret_is_found_in_the_first_block_that_can_show_it() {
    // This looks after every single block. So the one with the claim is once the only new one, and later the only one
    // that has just become final.
    let mut bench = Bench::new("single", false);
    bench.act(Role::Buyer, Call::Open);
    bench.act(Role::Buyer, Call::Ready);
    bench.finalize();
    let mut nodes = bench.restarted(1);
    bench.look_with(&mut nodes, Role::Buyer).unwrap();
    bench.act(Role::Seller, Call::Claim);
    for number in 0..18 {
        let view = bench.look_with(&mut nodes, Role::Buyer).unwrap();
        let secrets = [view.latest.secret, view.fixed.secret].map(|secret| secret.is_some());
        assert_eq!(secrets, [true, number >= 16], "{number}");
        bench.time += 1;
        bench.chain.mine(bench.time);
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn an_empty_escrow_is_not_searched_from_the_beginning_again_and_again() {
    // The issuer takes the payment away, so no event will ever say that it went out. For days, the program looks for it
    // where it could be, and reads every other block only once. That can happen before the claim, or in the third
    // round.
    for round_of_loss in [None, Some(2)] {
        let mut bench = Bench::new(&format!("empty-{}", round_of_loss.is_some()), true);
        bench.act(Role::Buyer, Call::Approve(AMOUNT));
        bench.act(Role::Buyer, Call::Open);
        bench.act(Role::Buyer, Call::Ready);
        bench.chain.mine_many(3000, bench.time + 1, 1);
        if round_of_loss.is_none() {
            bench.chain.take_away(bench.token, bench.escrow());
        } else {
            let freeze = [word(&bench.escrow()), word(&[1])];
            bench.chain.send(bench.token, "freeze(address,bool)", &freeze);
        }
        bench.time = bench.chain.time();
        bench.act(Role::Seller, Call::Claim);
        bench.finalize();
        let searched = Arc::new(AtomicUsize::new(0));
        let count = searched.clone();
        bench.relays[0].allow(move |method, parameters| {
            if method == "eth_getLogs" {
                let [from, to] = ["fromBlock", "toBlock"].map(|name| quantity(&parameters[0][name]));
                count.fetch_add((to + 1 - from) as usize, Ordering::SeqCst);
            }
            true
        });
        let mut nodes = bench.restarted(1);
        for round in 0..5 {
            if round_of_loss == Some(round) {
                bench.chain.take_away(bench.token, bench.escrow());
            }
            let empty = round_of_loss.is_none_or(|lost| lost <= round);
            for _ in 0..3 {
                let view = bench.look_with(&mut nodes, Role::Seller).unwrap();
                assert_eq!((view.latest.paid_out, view.fixed.paid_out), (false, false));
                assert_eq!(view.latest.balance == 0, empty);
            }
            // An event can come late. So each look reads the 5000 blocks again in which the payment got lost.
            let most = if empty && round_of_loss.is_some() {
                25_500
            } else {
                5_500
            };
            let blocks = searched.swap(0, Ordering::SeqCst);
            assert!((1..most).contains(&blocks), "{blocks} blocks in round {round}");
            bench.chain.mine_many(5000, bench.time + 1, 1);
            bench.time += 5000;
        }
    }
}

// ------------------------------------------------------------------------------ Sources that fail or tell lies

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn events_that_come_late_are_found() {
    // Some sources need a moment before they show the events of a new block. Here, both do that, even when the block is
    // final already.
    let mut bench = Bench::new("late", false);
    bench.act(Role::Buyer, Call::Open);
    bench.act(Role::Buyer, Call::Ready);
    bench.finalize();
    let urls = [&bench.relays[0], &bench.relays[1]].map(|relay| relay.url.clone());
    let urls = [&*urls[0], &*urls[1]];
    let mut nodes = EvmNodes::new(bench.profile, &urls, Accounts::default()).unwrap();
    let ready = bench.look_with(&mut nodes, Role::Buyer).unwrap();
    assert_eq!(
        (ready.latest.state, ready.fixed.state),
        (EscrowState::Ready, EscrowState::Ready)
    );

    // As long as nothing happens, a look needs few requests, and it searches nothing.
    bench.relays[0].asked.lock().unwrap().clear();
    assert_eq!(bench.look_with(&mut nodes, Role::Buyer), Ok(ready));
    let asked = std::mem::take(&mut *bench.relays[0].asked.lock().unwrap());
    let count = |name: &str| asked.iter().filter(|method| *method == name).count();
    assert_eq!(count("eth_getLogs"), 0, "{asked:?}");
    assert!(
        count("eth_getBlockByNumber") <= 4 && asked.len() <= 15,
        "{asked:?}"
    );

    bench.act(Role::Seller, Call::Claim);
    bench.finalize();
    let truth = bench.look(Role::Buyer);
    let [secret, paid_out] = ["Claimed(uint256)", "PaidOut(address,uint256)"].map(topic);
    let hide = |bench: &Bench, hidden: Vec<String>| {
        for relay in &bench.relays {
            let hidden = hidden.clone();
            relay.change(move |method, _, answer| {
                if let ("eth_getLogs", Some(events)) = (method, answer["result"].as_array_mut()) {
                    events.retain(|event| !hidden.iter().any(|topic| event["topics"][0] == **topic));
                }
                true
            });
        }
    };
    hide(&bench, vec![secret, paid_out.clone()]);
    let error = bench.look_with(&mut nodes, Role::Buyer).unwrap_err();
    assert!(error.0.contains("the events do not fit"), "{error}");
    hide(&bench, vec![paid_out]);
    let view = bench.look_with(&mut nodes, Role::Buyer).unwrap();
    assert_eq!(
        (view.latest.secret, view.latest.paid_out),
        (truth.latest.secret, false)
    );
    assert_eq!(
        (view.fixed.secret, view.fixed.paid_out),
        (truth.latest.secret, false)
    );
    hide(&bench, vec![]);
    assert!(bench.look_with(&mut nodes, Role::Buyer).unwrap().latest.paid_out);
    bench.pass(20);
    let truth = bench.look(Role::Buyer);
    assert!(truth.fixed.paid_out);
    assert_eq!(bench.look_with(&mut nodes, Role::Buyer), Ok(truth));
}

/// All values in an answer that matter to the program. A block has many more.
fn leaves<'a>(value: &'a mut Value, found: &mut Vec<&'a mut Value>) {
    match value {
        Value::Array(list) => list.iter_mut().for_each(|value| leaves(value, found)),
        Value::Object(fields) => {
            let block = fields.contains_key("parentHash");
            let useful = ["number", "hash", "timestamp", "baseFeePerGas"];
            let useful = fields
                .iter_mut()
                .filter(|(name, _)| !block || useful.contains(&name.as_str()));
            useful.for_each(|(_, value)| leaves(value, found));
        }
        leaf => found.push(leaf),
    }
}

/// Things that a broken or a dishonest source could say instead.
fn lies(truth: &Value) -> Vec<Value> {
    let mut lies = vec![
        Value::Null,
        json!("0x"),
        json!("0x0"),
        json!("0x1"),
        json!(7),
        json!([]),
        json!({}),
    ];
    lies.push(json!(format!("0x{}", "f".repeat(64))));
    if let Some(text) = truth.as_str() {
        // Another last digit, and another one in front.
        let last = if text.ends_with('1') { '2' } else { '1' };
        lies.push(json!(format!("{}{last}", &text[..text.len().max(1) - 1])));
        lies.push(json!(text.replacen("0x", "0x1", 1)));
    }
    lies.retain(|lie| lie != truth);
    lies
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_source_that_lies_changes_nothing() {
    let mut bench = Bench::new("lies", true);
    bench.act(Role::Buyer, Call::Approve(AMOUNT));
    bench.act(Role::Buyer, Call::Open);
    bench.finalize();
    bench.act(Role::Buyer, Call::Ready);
    bench.finalize();
    bench.act(Role::Seller, Call::Claim);
    let truth = bench.look(Role::Seller);

    // Every value in every answer of one source is replaced with every lie, one at a time.
    let (mut place, mut looks, mut errors) = ((0, 0), 0, 0);
    loop {
        // How many requests and how many values there are.
        let counted = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)));
        let mut more = 1;
        let mut lie = 0;
        while lie < more {
            let counts = counted.clone();
            counts.0.store(0, Ordering::SeqCst);
            bench.relays[0].change(move |_, _, answer| {
                let request = counts.0.fetch_add(1, Ordering::SeqCst);
                if request == place.0 {
                    let mut found = Vec::new();
                    leaves(&mut answer["result"], &mut found);
                    counts.1.store(found.len(), Ordering::SeqCst);
                    if let Some(leaf) = found.get_mut(place.1) {
                        let lies = lies(leaf);
                        counts.2.store(lies.len(), Ordering::SeqCst);
                        **leaf = lies[lie].clone();
                    }
                }
                true
            });
            // With one honest source, there is no answer or the right one. With two, there is always the right one.
            match bench.look_with(&mut bench.restarted(1), Role::Seller) {
                Ok(view) => assert_eq!(view, truth, "request {}, value {}, lie {lie}", place.0, place.1),
                Err(_) => errors += 1,
            }
            let view = bench.look_with(&mut bench.restarted(2), Role::Seller);
            assert_eq!(
                view,
                Ok(truth.clone()),
                "request {}, value {}, lie {lie}",
                place.0,
                place.1
            );
            looks += 2;
            more = counted.2.load(Ordering::SeqCst);
            lie += 1;
        }
        place.1 += 1;
        if place.1 >= counted.1.load(Ordering::SeqCst) {
            place = (place.0 + 1, 0);
            if place.0 >= counted.0.load(Ordering::SeqCst) {
                break;
            }
        }
    }
    println!("{looks} looks, {errors} without an answer");
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn one_of_three_sources_may_fail() {
    let mut bench = Bench::new("fail", false);
    bench.act(Role::Buyer, Call::Open);
    let truth = bench.look(Role::Buyer);
    let old: Vec<Value> = ["latest", "finalized"]
        .map(|tag| bench.chain.rpc.call("eth_getBlockByNumber", json!([tag, false])))
        .into();

    // It closes every connection.
    bench.relays[0].change(|_, _, _| false);
    let mut nodes = bench.restarted(2);
    assert_eq!(bench.look_with(&mut nodes, Role::Buyer), Ok(truth.clone()));
    assert_eq!(
        nodes.problems().len(),
        1,
        "the user should hear about it: {:?}",
        nodes.problems()
    );
    assert!(nodes.problems()[0].starts_with(&bench.relays[0].url));
    let error = bench.look_with(&mut bench.restarted(1), Role::Buyer).unwrap_err();
    assert!(error.0.contains(&bench.relays[0].url), "{error}");
    assert!(error.0.contains("two sources"), "{error}");

    // It belongs to another chain.
    bench.relays[0].change(|method, _, answer| {
        if method == "eth_chainId" {
            answer["result"] = "0x1".into();
        }
        true
    });
    assert_eq!(
        bench.look_with(&mut bench.restarted(2), Role::Buyer),
        Ok(truth.clone())
    );
    let error = bench.look_with(&mut bench.restarted(1), Role::Buyer).unwrap_err();
    assert!(error.0.contains("this is chain \"0x1\", not 42161"), "{error}");

    // It works, but it can read nothing at a certain block. Some nodes have already forgotten the old state.
    bench.relays[0].change(|method, _, answer| {
        if method == "eth_call" {
            *answer = json!({"id": answer["id"], "error": {"code": -32000, "message": "missing trie node"}});
        }
        true
    });
    assert_eq!(bench.look_with(&mut bench.restarted(2), Role::Buyer), Ok(truth));
    let error = bench.look_with(&mut bench.restarted(1), Role::Buyer).unwrap_err();
    assert!(error.0.contains("missing trie node (-32000)"), "{error}");

    // It has stopped at an old block. For ten minutes that is good enough, and after that it is not.
    bench.relays[0].change(move |method, parameters, answer| {
        let tag = ["latest", "finalized"]
            .iter()
            .position(|tag| parameters[0] == *tag);
        if let (true, Some(tag)) = (method == "eth_getBlockByNumber", tag) {
            answer["result"] = old[tag].clone();
        }
        true
    });
    let mut nodes = [bench.restarted(1), bench.restarted(2)];
    let opened_at = bench.time;
    bench.pass(600);
    let now = bench.look_with(&mut nodes[0], Role::Buyer).unwrap();
    assert_eq!((now.latest.time, now.alive), (opened_at, Some(true)));
    let now = bench.look_with(&mut nodes[1], Role::Buyer).unwrap();
    assert_eq!((now.latest.time, now.alive), (bench.time, Some(true)));
    bench.pass(20);
    let error = bench.look_with(&mut nodes[0], Role::Buyer).unwrap_err();
    assert!(error.0.contains("old blocks"), "{error}");
    let now = bench.look_with(&mut nodes[1], Role::Buyer).unwrap();
    assert_eq!((now.latest.time, now.alive), (bench.time, Some(true)));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_chain_that_stops_is_noticed() {
    let mut bench = Bench::new("stops", false);
    let alive = |bench: &Bench, nodes: &mut EvmNodes| bench.look_with(nodes, Role::Buyer).unwrap().alive;
    let mut nodes = bench.restarted(2);
    assert_eq!(alive(&bench, &mut nodes), Some(true));
    bench.time += 600;
    assert_eq!(alive(&bench, &mut nodes), Some(true));
    let mut new = bench.restarted(2);
    assert_eq!(
        alive(&bench, &mut new),
        Some(true),
        "the block is ten minutes old, so it may have been new"
    );
    bench.time += 1;
    assert_eq!(alive(&bench, &mut nodes), Some(false));
    assert_eq!(alive(&bench, &mut new), Some(true));

    // A program that has just started cannot know that. It has to watch the chain for ten minutes.
    let mut new = bench.restarted(2);
    assert_eq!(alive(&bench, &mut new), None);
    bench.time += 600;
    assert_eq!(alive(&bench, &mut new), None);
    bench.time += 1;
    assert_eq!(alive(&bench, &mut new), Some(false));

    // It works again. The first block may even be dated far back.
    bench.chain.mine(bench.chain.time() + 1);
    assert_eq!(alive(&bench, &mut new), Some(true));
    assert_eq!(alive(&bench, &mut nodes), Some(true));
    bench.time += 601;
    assert_eq!(alive(&bench, &mut nodes), Some(false));

    // One source invents new blocks, and another one does not.
    let next = Arc::new(AtomicUsize::new(1000));
    bench.relays[0].change(move |method, parameters, answer| {
        if method == "eth_getBlockByNumber" && parameters[0] == "latest" {
            answer["result"]["number"] = json!(format!("{:#x}", next.fetch_add(1, Ordering::SeqCst)));
        }
        true
    });
    let mut two = bench.restarted(1);
    for _ in 0..3 {
        // Everything that the liar shows for the block of the honest source is right, but this is not clear.
        assert_eq!(alive(&bench, &mut two), None);
        assert_eq!(
            alive(&bench, &mut nodes),
            Some(false),
            "two honest sources are enough"
        );
        bench.time += 601;
    }
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_source_that_searches_only_few_blocks_is_enough() {
    let mut bench = Bench::new("search", true);
    bench.pass(3 * HOUR);
    bench.act(Role::Buyer, Call::Approve(AMOUNT));
    bench.act(Role::Buyer, Call::Open);
    let opened = bench.chain.number();
    for _ in 0..3 {
        bench.chain.mine_many(1500, bench.time + 1, 1);
        bench.time += 1500;
        bench.finalize();
    }
    bench.act(Role::Buyer, Call::Refund);
    bench.chain.mine_many(300, bench.time + 1, 1);
    bench.time += 300;
    let truth = bench.look(Role::Buyer);
    assert_eq!(truth.fixed.state, EscrowState::Refunded);

    // The most blocks in which the source looks for events at once, and the most looks that a program needs for all of
    // them after a restart.
    for (most, limit) in [(10_000, 1), (1000, 1), (100, 3), (30, 8)] {
        for relay in &bench.relays {
            relay.change(move |method, parameters, answer| {
                let number = |name: &str| quantity(&parameters[0][name]);
                if method == "eth_getLogs" && number("toBlock") - number("fromBlock") >= most {
                    let error = json!({"code": -32005, "message": "the range is too large"});
                    *answer = json!({"id": answer["id"], "error": error});
                }
                true
            });
        }
        let relays = [&bench.relays[0], &bench.relays[1]];
        let urls = relays.map(|relay| relay.url.as_str());
        let mut nodes = EvmNodes::new(bench.profile, &urls, accounts().0).unwrap();
        let mut looks = 1;
        while let Err(error) = bench.look_with(&mut nodes, Role::Buyer) {
            assert!(
                error.0.contains("more blocks to search"),
                "{most} blocks: {error}"
            );
            looks += 1;
            assert!(looks <= limit, "{looks} looks with {most} blocks");
        }
        println!("at most {most} blocks: {looks} looks");
        // After that, it searches only new blocks.
        for relay in relays {
            relay.asked.lock().unwrap().clear();
        }
        assert_eq!(bench.look_with(&mut nodes, Role::Buyer), Ok(truth.clone()));
        let asked = relays[0].asked.lock().unwrap();
        let searches = asked.iter().filter(|method| *method == "eth_getLogs").count();
        assert!(searches <= 30, "{searches} searches with {most} blocks");
    }
    println!(
        "opened in block {opened}, now it is block {}",
        bench.chain.number()
    );
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn undone_blocks_are_forgotten() {
    let mut bench = Bench::new("undo", false);
    let nonce = bench.look(Role::Buyer).nonce;
    let opening = bench.sign(Role::Buyer, Call::Open, nonce);
    let send = |bench: &mut Bench, time: u64| {
        bench.nodes.send(&opening.raw).unwrap();
        bench.time = time;
        bench.chain.mine(time);
    };
    let begin = bench.time;
    send(&mut bench, begin + 10);
    let first = bench.open(bench.time);
    bench.expect(&first, &NOTHING);
    // The chain undoes the opening, and does it again: at another time, at the same time in another block, and not.
    let undo = |bench: &Bench, blocks: u64| {
        bench.chain.rpc.call("anvil_rollback", json!([blocks]));
    };
    undo(&bench, 1);
    assert_eq!(bench.look(Role::Buyer).latest.state, EscrowState::None);
    send(&mut bench, begin + 20);
    let second = bench.open(begin + 20);
    bench.expect(&second, &NOTHING);
    undo(&bench, 1);
    bench.chain.mine_many(5, begin + 11, 1);
    send(&mut bench, begin + 20);
    bench.expect(&second, &NOTHING);
    undo(&bench, 6);
    bench.time += 1;
    bench.chain.mine(bench.time);
    let view = bench.look(Role::Buyer);
    assert_eq!((view.latest.state, view.nonce), (EscrowState::None, 0));
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn an_undone_claim_is_forgotten() {
    // The token is paused, so the claim pays nothing. Then the chain undoes both, and has the claim one block earlier.
    let mut bench = Bench::new("undo-claim", true);
    bench.act(Role::Buyer, Call::Approve(AMOUNT));
    bench.act(Role::Buyer, Call::Open);
    let open = bench.open(bench.time);
    bench.act(Role::Buyer, Call::Ready);
    bench.finalize();
    let ready = Snapshot {
        state: EscrowState::Ready,
        turn: Some(Role::Seller),
        ..open.clone()
    };
    bench.expect(&ready, &ready);
    let nonce = bench.look(Role::Seller).nonce;
    let claim = bench.sign(Role::Seller, Call::Claim, nonce);
    let begin = bench.time;
    let send = |bench: &mut Bench, time: u64| {
        bench.nodes.send(&claim.raw).unwrap();
        bench.time = time;
        bench.chain.mine(time);
    };
    bench.chain.send(bench.token, "pause(bool)", &[word(&[1])]);
    send(&mut bench, begin + 20);
    let claimed = Snapshot {
        state: EscrowState::Claimed,
        turn: None,
        secret: Some(*bench.secrets[1].to_evm_word()),
        ..open
    };
    bench.expect(&claimed, &ready);
    let final_one = bench.look(Role::Buyer).fixed.time;
    bench.chain.rpc.call("anvil_rollback", json!([2]));
    send(&mut bench, begin + 20);
    bench.time += 1;
    bench.chain.mine(bench.time);
    // The final block is still the same, so a program could believe that it knows everything after it.
    assert_eq!(bench.look(Role::Buyer).fixed.time, final_one);
    let paid = Snapshot {
        balance: 0,
        paid_out: true,
        ..claimed
    };
    bench.expect(&paid, &ready);
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn a_transaction_goes_to_all_sources() {
    let mut bench = Bench::new("send", false);
    let opening = bench.sign(Role::Buyer, Call::Open, 0);
    // One source keeps it back, and one does not work at all.
    bench.relays[0].change(|_, _, _| false);
    let mut nodes = bench.restarted(1);
    assert_eq!(nodes.send(&opening.raw), Ok(()));
    // If none of them takes it, the user hears why.
    let mut poor = bench.sign(Role::Seller, Call::Payout, 0);
    let error = nodes.send(&poor.raw);
    assert_eq!(error, Ok(()), "nobody checks yet what the transaction does");
    bench.chain.give_eth(bench.terms.seller, 1);
    poor = bench.sign(Role::Seller, Call::Payout, 1);
    let error = nodes.send(&poor.raw).unwrap_err();
    assert!(error.0.to_lowercase().contains("insufficient funds"), "{error}");
    assert!(error.0.contains(&bench.relays[0].url), "{error}");
}

#[test]
#[ignore = "needs anvil and the compiled contracts"]
fn arbitrum_says_what_a_transaction_pays_for_ethereum() {
    let bench = Bench::new("gas", false);
    let artifact =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/out/Arbitrum.sol/NodeInterface.json");
    let artifact: Value = serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap();
    let node = "0x00000000000000000000000000000000000000c8";
    bench.chain.rpc.call(
        "anvil_setCode",
        json!([node, artifact["deployedBytecode"]["object"]]),
    );
    // Anvil's stand-in wants 16 gas for each byte.
    let view = bench.look_with(&mut bench.restarted(1), Role::Buyer).unwrap();
    assert_eq!(view.data_gas, 16 * 384);
    // Two sources may differ, but not by more than a factor of 2.
    for (estimate, good) in [
        (12_288, true),
        (12_289, true),
        (12_290, false),
        (3072, true),
        (3071, false),
    ] {
        bench.relays[0].change(move |method, parameters, answer| {
            if method == "eth_call" && parameters[0]["to"] == node {
                answer["result"] = json!(format!("0x{estimate:064x}{:0128x}", 0));
            }
            true
        });
        let view = bench.look_with(&mut bench.restarted(1), Role::Buyer);
        assert_eq!(view.is_ok(), good, "{estimate}");
    }
}
