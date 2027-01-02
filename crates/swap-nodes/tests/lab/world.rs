// SPDX-License-Identifier: BSD-3-Clause
//! A whole world with real programs: Arbitrum One, Ethereum, Ombre, and two people who swap. The time passes only when
//! a test wants that, minute by minute.

use super::evm::*;
use super::ombre::*;
use super::signers::*;
use super::*;
use std::sync::OnceLock;
use swap_engine::*;
use swap_keys::*;
use swap_nodes::*;
use zeroize::Zeroizing;

/// What the buyers pay here.
pub const PRICE: u128 = 40_000_000;
/// How much OMB is swapped here.
pub const AMOUNT: u64 = 3 * OMB;

/// Everything outside of the two programs.
pub struct World {
    pub folder: PathBuf,
    pub arbitrum: Anvil,
    pub ethereum: Anvil,
    pub ombre: Ombred,
    pub profile: ChainProfile,
    pub token: EvmAddress,
    pub time: u64,
    /// Arbitrum makes no blocks.
    pub stopped: bool,
    /// How many messages of the inbox on Ethereum have arrived on Arbitrum.
    taken: u64,
    /// The signers of Ombre's checkpoints, if there are any, and who shows their contract.
    pub council: Option<(Council, Algorand)>,
    /// Whether the signers are at work.
    pub at_work: bool,
}

/// One of the two people: the engine with its journal, the nodes and the wallets.
pub struct Party {
    pub engine: Engine,
    pub evm: EvmNodes,
    pub ombre: OmbreNodes,
    pub account: EvmAddress,
    pub payer: EvmAddress,
}

/// The two sources through which one person sees Arbitrum, the one for Ethereum, and everything else that this
/// person's program needs to know.
pub struct Access {
    pub relays: [Relay; 2],
    pub ethereum: Relay,
    pub config: Value,
}

/// A chain with enough blocks, on which the seller has OMB, and the wallets of both. Making it takes a while, so every
/// world gets a copy.
pub fn template() -> &'static Path {
    static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let folder = folder("template");
        let node = Ombred::start(&folder);
        let mut seller = node.user("seller");
        // Everything that the seller has can be spent at once.
        node.mine(40, &seller.address().unwrap());
        node.mine(70, &nobody());
        seller.balance().unwrap();
        node.user("buyer").balance().unwrap();
        folder
    })
}

pub fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

impl World {
    /// A world in which Ombre has no signers.
    pub fn new(name: &str) -> Self {
        let folder = folder(name);
        copy(template(), &folder);
        let ombre = Ombred::start(&folder);
        Self::around(ombre, None)
    }

    pub fn with_signers(name: &str) -> Self {
        let (folder, council) = (folder(name), Council::new(1, 4711));
        copy(template(), &folder);
        let more = ["--test-signer-list", &council.list(), "--checkpoint-signer"];
        let ombre = Ombred::start_with(&folder, &more);
        let mut world = Self::around(ombre, Some((council, Algorand::new(false))));
        world.decide();
        world
    }

    fn around(ombre: Ombred, council: Option<(Council, Algorand)>) -> Self {
        let folder = ombre.folder.clone();
        let arbitrum = Anvil::start(ARBITRUM_ONE, &folder);
        let ethereum = Anvil::start(1, &folder);
        let (mut profile, token) = deploy(&arbitrum);
        profile.inbox = Some(deploy_inbox(&ethereum));
        let time = START + HOUR;
        arbitrum.mine_many(20, time - 1200, 60);
        ethereum.mine_many(20, time - 240, 12);
        Self {
            folder,
            arbitrum,
            ethereum,
            ombre,
            profile,
            token,
            time,
            stopped: false,
            taken: 0,
            council,
            at_work: true,
        }
    }

    /// What somebody's program needs to know. The accounts get ETH and tokens, but only the seller's wallet has OMB.
    pub fn access(&self, name: &str) -> Access {
        let relays = [(); 2].map(|()| Relay::new(self.arbitrum.rpc.clone()));
        let ethereum = Relay::new(self.ethereum.rpc.clone());
        let inbox = self.profile.inbox.unwrap();
        let key = if name == "buyer" { [0xb1; 32] } else { [0x5e; 32] };
        let mut accounts = Accounts::default();
        let account = accounts.add(Zeroizing::new(key)).unwrap();
        let payer = accounts.add(Zeroizing::new(key.map(|byte| byte ^ 0xff))).unwrap();
        self.arbitrum.give_eth(account, ONE_ETH);
        self.arbitrum.send(
            self.token,
            "mint(address,uint256)",
            &[word(&account), word(&PRICE.to_be_bytes())],
        );
        self.ethereum.give_eth(payer, ONE_ETH);
        self.ethereum.rpc.call("evm_mine", json!([]));
        let config = json!({
            "folder": self.folder.join(name),
            "key": hex(&key),
            "sources": relays.each_ref().map(|relay| &relay.url),
            "ethereum": ethereum.url,
            "ombre": self.ombre.port,
            "signers": self.council.iter().map(|(council, _)| council.list()).collect::<Vec<_>>(),
            "algorand": self.council.iter().map(|(_, algorand)| &algorand.url).collect::<Vec<_>>(),
            "factory": hex(&self.profile.factory.unwrap()),
            "token": hex(&self.token),
            "inbox": [hex(&inbox.inbox), hex(&inbox.bridge), hex(&inbox.sequencer_inbox)],
        });
        Access {
            relays,
            ethereum,
            config,
        }
    }

    /// Lets one minute pass on all chains.
    pub fn minute(&mut self) {
        self.minutes(1);
    }

    /// Lets some minutes pass at once. Ethereum makes five blocks in a minute, and each of the others one. In more than
    /// five minutes, Ombre makes only two blocks, because each one takes a while and nobody needs more.
    pub fn minutes(&mut self, count: u64) {
        let begin = self.time;
        self.time += count * MINUTE;
        self.ethereum.mine_many(5 * count, begin + 12, 12);
        self.take_messages();
        if !self.stopped {
            self.arbitrum.mine_many(count, begin + MINUTE, MINUTE);
        }
        self.ombre.mine(if count > 5 { 2 } else { count }, &nobody());
        self.decide();
    }

    fn decide(&mut self) {
        if let Some((council, algorand)) = &mut self.council
            && self.at_work
        {
            council.work(&self.ombre, algorand);
        }
    }

    /// Does on Arbitrum what was forced on Ethereum. While Arbitrum works, it takes everything out by itself.
    fn take_messages(&mut self) {
        let inbox = self.profile.inbox.unwrap();
        let forced = taken(&self.ethereum, &inbox);
        let waiting = messages(&self.ethereum, &inbox, self.taken);
        for raw in waiting.into_iter().take((forced - self.taken) as usize) {
            let _ = self
                .arbitrum
                .rpc
                .try_call("eth_sendRawTransaction", json!([hex(&raw)]));
            if self.stopped {
                self.arbitrum.mine(self.time);
            }
        }
        self.taken = forced;
    }
}

impl Party {
    /// Starts somebody's program, with everything that it knows from before.
    pub fn open(config: &Value, clock: u64) -> Self {
        let address = |value: &Value| -> EvmAddress { from_hex(value).try_into().unwrap() };
        let folder = PathBuf::from(config["folder"].as_str().unwrap());
        let inbox = &config["inbox"];
        let profile = ChainProfile {
            inbox: Some(Inbox {
                ethereum: 1,
                inbox: address(&inbox[0]),
                bridge: address(&inbox[1]),
                sequencer_inbox: address(&inbox[2]),
            }),
            ..profile(address(&config["factory"]), address(&config["token"]))
        };
        let key: [u8; 32] = from_hex(&config["key"]).try_into().unwrap();
        let mut accounts = Accounts::default();
        let account = accounts.add(Zeroizing::new(key)).unwrap();
        let payer = accounts.add(Zeroizing::new(key.map(|byte| byte ^ 0xff))).unwrap();
        let sources = config["sources"].as_array().unwrap().iter();
        let sources: Vec<&str> = sources.map(|url| url.as_str().unwrap()).collect();
        let evm = EvmNodes::new(profile, &sources, accounts).unwrap();
        let evm = evm
            .through_ethereum(config["ethereum"].as_str().unwrap(), payer)
            .unwrap();
        let texts = |name: &str| {
            let texts = config[name].as_array().into_iter().flatten();
            texts.map(|text| text.as_str().unwrap().to_owned()).collect()
        };
        let mut ombre = OmbreNodes::start(OmbreSettings {
            wallet_program: program("ombre-wallet-rpc"),
            node_port: config["ombre"].as_u64().unwrap() as u16,
            node_login: None,
            network: Network::Regtest,
            signers: texts("signers"),
            algorand: texts("algorand"),
            proxy: None,
            folder: folder.clone(),
            ports: 25000..=25999,
        })
        .unwrap();
        ombre.open_wallet("wallet", "a password").unwrap();
        let limits = Limits {
            omb_per_swap: 10 * OMB,
            swaps: 3,
            confirmations: vec![(0, 20)],
        };
        let journal = Journal::open(&folder.join("journal.db")).unwrap();
        Self {
            engine: Engine::open(journal, profile, limits, clock).unwrap(),
            evm,
            ombre,
            account,
            payer,
        }
    }

    /// Lets the engine do something with this side's nodes.
    pub fn with<T>(&mut self, clock: u64, call: impl FnOnce(&mut Engine, &mut Chains<'_>) -> T) -> T {
        let mut chains = Chains {
            evm: &mut self.evm,
            ombre: &mut self.ombre,
            clock,
        };
        call(&mut self.engine, &mut chains)
    }

    /// Does everything that can be done now, and says what each swap waits for.
    pub fn work(&mut self, clock: u64) -> Vec<(SwapId, Step)> {
        let mut last = Vec::new();
        for id in self.engine.unfinished() {
            loop {
                let step = self
                    .with(clock, |engine, chains| engine.step(id, chains))
                    .unwrap();
                if step != Step::Moved {
                    last.push((id, step));
                    break;
                }
            }
        }
        last
    }

    pub fn outcome(&self, id: SwapId) -> Option<Outcome> {
        self.engine.swap(id).unwrap().outcome()
    }
}

pub fn trade(asset: EvmAddress) -> Trade {
    Trade {
        omb_amount: AMOUNT,
        asset,
        asset_amount: PRICE,
        confirmations: 20,
    }
}

/// Lets two programs talk. Gives the number of the swap for the maker and for the taker.
pub fn talk(
    maker: &mut Party,
    taker: &mut Party,
    taker_role: Role,
    trade: &Trade,
    clock: u64,
) -> [SwapId; 2] {
    let maker_role = if taker_role == Role::Buyer {
        Role::Seller
    } else {
        Role::Buyer
    };
    let (maker_account, taker_account) = (maker.account, taker.account);
    let mut offer = maker
        .with(clock, |e, c| e.offer(maker_role, maker_account, trade.clone(), c))
        .unwrap();
    let (mut answer, first) = taker
        .with(clock, |e, c| e.take(taker_role, taker_account, trade.clone(), c))
        .unwrap();
    let (mut for_maker, mut found) = (vec![first], [None, None]);
    while !for_maker.is_empty() {
        let mut for_taker = Vec::new();
        for message in for_maker.drain(..) {
            let reply = maker
                .with(clock, |e, c| e.receive(&mut offer, &message, c))
                .unwrap();
            for_taker.extend(reply.messages);
            found[0] = reply.swap.or(found[0]);
        }
        for message in for_taker {
            let reply = taker
                .with(clock, |e, c| e.receive(&mut answer, &message, c))
                .unwrap();
            for_maker.extend(reply.messages);
            found[1] = reply.swap.or(found[1]);
        }
    }
    found.map(Option::unwrap)
}
