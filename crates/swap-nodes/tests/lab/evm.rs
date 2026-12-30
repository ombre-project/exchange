// SPDX-License-Identifier: BSD-3-Clause
//! Anvil as Arbitrum One and as Ethereum, with this project's contracts.

use super::*;
use swap_engine::*;
use swap_keys::*;

pub const START: u64 = 1_800_000_000;
pub const HOUR: u64 = 3600;
pub const MINUTE: u64 = 60;
pub const ONE_ETH: u128 = 1_000_000_000_000_000_000;
pub const GWEI: u128 = 1_000_000_000;
pub const ETH: EvmAddress = [0; 20];

/// The factory is the first contract of this account, so it has the same address in every test.
pub const DEPLOYER: &str = "0xd3910000000000000000000000000000000000d3";

pub fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("0x{digits}")
}

pub fn from_hex(text: &Value) -> Vec<u8> {
    let digits = text.as_str().unwrap().strip_prefix("0x").unwrap().as_bytes();
    let byte = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    digits.chunks(2).map(byte).collect()
}

pub fn quantity(value: &Value) -> u128 {
    u128::from_str_radix(value.as_str().unwrap().strip_prefix("0x").unwrap(), 16).unwrap()
}

/// One parameter of a call.
pub fn word(bytes: &[u8]) -> String {
    format!("{:0>64}", hex(bytes)[2..].to_owned())
}

/// How an event is marked.
pub fn topic(signature: &str) -> String {
    hex(&message::message_hash(signature.as_bytes()))
}

/// The first digits of a call.
pub fn selector(signature: &str) -> String {
    topic(signature)[2..10].to_owned()
}

/// A chain of one test.
pub struct Anvil {
    pub rpc: Rpc,
    _program: Program,
}

impl Anvil {
    /// A chain that makes a block only if a test wants one. The last final block is 16 blocks behind the newest one.
    pub fn start(chain_id: u64, folder: &Path) -> Self {
        let time = START.to_string();
        Self::start_with(
            chain_id,
            folder,
            &["--no-mining", "--slots-in-an-epoch", "8", "--timestamp", &time],
        )
    }

    pub fn start_with(chain_id: u64, folder: &Path, more: &[&str]) -> Self {
        let port = free_port();
        let program = std::env::var("ANVIL").unwrap_or("anvil".into());
        let (port_text, chain_id_text) = (port.to_string(), chain_id.to_string());
        let mut arguments = vec![
            "--port",
            &port_text,
            "--chain-id",
            &chain_id_text,
            "--hardfork",
            "osaka",
            "--gas-limit",
            "1000000000",
            "--order",
            "fifo",
            "--accounts",
            "1",
        ];
        arguments.extend(more);
        let program = Program::start(
            Path::new(&program),
            &arguments,
            &folder.join(format!("{chain_id}.txt")),
        );
        let rpc = Rpc::new(port, "");
        rpc.wait("eth_chainId");
        rpc.call("anvil_impersonateAccount", json!([DEPLOYER]));
        rpc.call(
            "anvil_setBalance",
            json!([DEPLOYER, format!("{:#x}", 1000 * ONE_ETH)]),
        );
        Self {
            rpc,
            _program: program,
        }
    }

    /// Makes a block with this time.
    pub fn mine(&self, time: u64) {
        self.rpc.call("evm_setNextBlockTimestamp", json!([time]));
        self.rpc.call("evm_mine", json!([]));
    }

    /// Makes so many blocks, the first one with this time, and then one every `pause` seconds. Anvil's own clock has no
    /// part in this: while a computer is busy, that would add a second here and there.
    pub fn mine_many(&self, count: u64, time: u64, pause: u64) {
        if count > 0 {
            self.mine(time);
        }
        if count > 2 {
            self.rpc.call("anvil_setBlockTimestampInterval", json!([pause]));
            self.rpc.call("anvil_mine", json!([count - 2]));
            self.rpc.call("anvil_removeBlockTimestampInterval", json!([]));
        }
        if count > 1 {
            self.mine(time + (count - 1) * pause);
        }
    }

    pub fn time(&self) -> u64 {
        quantity(&self.rpc.call("eth_getBlockByNumber", json!(["latest", false]))["timestamp"]) as u64
    }

    pub fn time_of(&self, block: u64) -> u64 {
        let block = self
            .rpc
            .call("eth_getBlockByNumber", json!([format!("{block:#x}"), false]));
        quantity(&block["timestamp"]) as u64
    }

    pub fn number(&self) -> u64 {
        quantity(&self.rpc.call("eth_blockNumber", json!([]))) as u64
    }

    /// Creates a contract. The file must have been compiled by `forge build`.
    pub fn deploy(&self, contract: &str, arguments: &str) -> EvmAddress {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/out")
            .join(contract);
        let text = std::fs::read(&path);
        let text =
            text.unwrap_or_else(|_| panic!("{} is missing: run `forge build` in contracts", path.display()));
        let artifact: Value = serde_json::from_slice(&text).unwrap();
        let code = artifact["bytecode"]["object"].as_str().unwrap();
        let receipt = self.transact(json!({"from": DEPLOYER, "data": format!("{code}{arguments}")}));
        from_hex(&receipt["contractAddress"]).try_into().unwrap()
    }

    /// Calls a contract as somebody who needs no rights.
    pub fn send(&self, to: EvmAddress, signature: &str, arguments: &[String]) {
        let data = format!("0x{}{}", selector(signature), arguments.concat());
        self.transact(json!({"from": DEPLOYER, "to": hex(&to), "data": data}));
    }

    pub fn transact(&self, mut transaction: Value) -> Value {
        transaction["gas"] = "0x1c9c380".into();
        let hash = self.rpc.call("eth_sendTransaction", json!([transaction]));
        self.rpc.call("evm_mine", json!([]));
        let receipt = self.rpc.call("eth_getTransactionReceipt", json!([hash]));
        assert_eq!(receipt["status"], "0x1", "{receipt}");
        receipt
    }

    pub fn call(&self, to: EvmAddress, signature: &str, arguments: &[String]) -> Vec<u8> {
        let data = format!("0x{}{}", selector(signature), arguments.concat());
        from_hex(
            &self
                .rpc
                .call("eth_call", json!([{"to": hex(&to), "data": data}, "latest"])),
        )
    }

    pub fn eth(&self, account: EvmAddress) -> u128 {
        quantity(&self.rpc.call("eth_getBalance", json!([hex(&account), "latest"])))
    }

    pub fn give_eth(&self, account: EvmAddress, amount: u128) {
        self.rpc
            .call("anvil_setBalance", json!([hex(&account), format!("{amount:#x}")]));
    }

    /// Takes everything away that an account has of a token, as some issuers can do.
    pub fn take_away(&self, token: EvmAddress, account: EvmAddress) {
        // The balances are in the first mapping of the contract.
        let place = from_hex(&json!(format!("0x{}{}", word(&account), word(&[0]))));
        let place = hex(&message::message_hash(&place));
        let nothing = format!("0x{}", word(&[0]));
        self.rpc
            .call("anvil_setStorageAt", json!([hex(&token), place, nothing]));
        assert_eq!(self.tokens(token, account), 0);
    }

    pub fn tokens(&self, token: EvmAddress, account: EvmAddress) -> u128 {
        let word = self.call(token, "balanceOf(address)", &[word(&account)]);
        u128::from_be_bytes(word[16..].try_into().unwrap())
    }
}

/// The contracts of the swaps and a token on a chain, and the profile that goes with them.
pub fn deploy(chain: &Anvil) -> (ChainProfile, EvmAddress) {
    let factory = chain.deploy("EscrowFactory.sol/EscrowFactory.json", "");
    let token = chain.deploy("Tokens.sol/Token.json", "");
    (profile(factory, token), token)
}

/// Arbitrum One with this factory, with one token, and with Ombre's private network.
pub fn profile(factory: EvmAddress, token: EvmAddress) -> ChainProfile {
    let asset = |name, address, decimals| Asset {
        name,
        address,
        decimals,
        approve_from_zero: false,
        for_tests: true,
    };
    ChainProfile {
        network: Network::Regtest,
        factory: Some(factory),
        assets: Box::leak(Box::new([asset("ETH", ETH, 18), asset("Test", token, 6)])),
        ..ChainProfile::ARBITRUM_ONE
    }
}

/// Stand-ins for the contracts through which transactions get into Arbitrum One from Ethereum.
pub fn deploy_inbox(ethereum: &Anvil) -> Inbox {
    let bridge = ethereum.deploy("Arbitrum.sol/Bridge.json", "");
    Inbox {
        ethereum: 1,
        inbox: ethereum.deploy("Arbitrum.sol/Inbox.json", &word(&bridge)),
        bridge,
        sequencer_inbox: ethereum.deploy("Arbitrum.sol/SequencerInbox.json", &word(&bridge)),
    }
}

/// The transactions that wait in the inbox or have waited there, from the given number on.
pub fn messages(ethereum: &Anvil, inbox: &Inbox, from: u64) -> Vec<Vec<u8>> {
    let topic = hex(&message::message_hash(b"InboxMessageDelivered(uint256,bytes)"));
    let filter = json!([{
        "address": hex(&inbox.inbox), "topics": [topic], "fromBlock": "0x0", "toBlock": "latest",
    }]);
    let events = ethereum.rpc.call("eth_getLogs", filter);
    let messages = events.as_array().unwrap().iter().map(|event| {
        let data = from_hex(&event["data"]);
        let length = u64::from_be_bytes(data[56..64].try_into().unwrap()) as usize;
        assert_eq!(data[64], 4, "a signed transaction");
        data[65..64 + length].to_vec()
    });
    messages.skip(from as usize).collect()
}

/// How many messages Arbitrum has taken out of the inbox.
pub fn taken(ethereum: &Anvil, inbox: &Inbox) -> u64 {
    let word = ethereum.call(inbox.sequencer_inbox, "totalDelayedMessagesRead()", &[]);
    u64::from_be_bytes(word[24..].try_into().unwrap())
}
