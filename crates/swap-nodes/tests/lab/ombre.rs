// SPDX-License-Identifier: BSD-3-Clause
//! Ombre's node on a private network, on which a test makes the blocks.

use super::*;
use swap_keys::*;
use swap_nodes::*;

/// 1 OMB in the smallest unit.
pub const OMB: u64 = 1_000_000_000;

pub struct Ombred {
    pub rpc: Rpc,
    pub port: u16,
    pub folder: PathBuf,
    _program: Program,
}

pub fn program(name: &str) -> PathBuf {
    let folder = std::env::var("OMBRE_BIN").expect("OMBRE_BIN must name the folder with ombred");
    Path::new(&folder).join(name)
}

/// An address for the rewards of blocks. Nobody has its keys.
pub fn nobody() -> String {
    let number = |n: u8| core::array::from_fn(|i| if i == 0 { n } else { 0 });
    let [a, b] = [7, 8].map(|n| SpendShare::from_bytes(&number(n)).unwrap().public());
    let [v, w] = [9, 10].map(|n| ViewShare::from_bytes(&number(n)).unwrap());
    JointAccount::new([&a, &b], [&v, &w])
        .unwrap()
        .address(Network::Regtest)
}

impl Ombred {
    pub fn start(folder: &Path) -> Self {
        Self::start_with(folder, &[])
    }

    pub fn start_with(folder: &Path, more: &[&str]) -> Self {
        let private = ["--regtest", "--keep-fakechain", "--fixed-difficulty", "1"];
        Self::start_network(folder, &[&private, more].concat())
    }

    /// A node of any network. It connects to nobody.
    pub fn start_network(folder: &Path, more: &[&str]) -> Self {
        let port = free_port();
        let (data, port_text) = (folder.join("ombred"), port.to_string());
        let mut arguments = vec![
            "--offline",
            "--data-dir",
            data.to_str().unwrap(),
            "--rpc-bind-ip",
            "127.0.0.1",
            "--rpc-bind-port",
            &port_text,
            "--rpc-ssl",
            "disabled",
            "--no-igd",
            "--no-zmq",
            "--non-interactive",
            "--disable-rpc-ban",
            "--log-level",
            "0",
        ];
        arguments.extend(more);
        let output = folder.join("ombred.txt");
        let program = Program::start(&program("ombred"), &arguments, &output);
        let rpc = Rpc::new(port, "/json_rpc");
        let end = Instant::now() + Duration::from_secs(60);
        while !std::fs::read_to_string(&output)
            .unwrap_or_default()
            .contains("RPC server started ok")
        {
            assert!(
                Instant::now() < end,
                "ombred does not start: {}",
                output.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self {
            rpc,
            port,
            folder: folder.into(),
            _program: program,
        }
    }

    /// Makes blocks. Their rewards go to this address.
    pub fn mine(&self, count: u64, address: &str) {
        // The node takes a payment into a block only after a step of its own, some milliseconds after it got it.
        let end = Instant::now() + Duration::from_secs(20);
        while self.waits_for_a_step() {
            assert!(Instant::now() < end, "a payment does not get ready for a block");
            std::thread::sleep(Duration::from_millis(5));
        }
        let blocks = json!({"amount_of_blocks": count, "wallet_address": address});
        self.rpc.call("generateblocks", blocks);
    }

    /// Whether the node has a transaction that it does not yet take into a block.
    fn waits_for_a_step(&self) -> bool {
        let answer = self.rpc.post("/get_transaction_pool_stats", &json!({})).unwrap();
        answer["pool_stats"]["num_not_relayed"].as_u64().unwrap_or(0) > 0
    }

    /// Takes away the newest blocks. What was in them is waiting for a block again.
    pub fn undo(&self, count: u64) {
        let answer = self.rpc.post("/pop_blocks", &json!({"nblocks": count})).unwrap();
        assert_eq!(answer["status"], "OK");
    }

    /// Shows the node all blocks of another one from this height on, without the payments in them. The node decides
    /// what it does with them.
    pub fn sees(&self, other: &Self, from: u64) {
        for height in from..other.height() {
            let block = other.rpc.call("get_block", json!({"height": height}));
            let _ = self.rpc.try_call("submit_block", json!([block["blob"]]));
        }
    }

    /// Lets the node forget all transactions that are in no block.
    pub fn forget(&self) {
        self.rpc.call("flush_txpool", json!({}));
    }

    pub fn height(&self) -> u64 {
        self.rpc.call("get_info", json!({}))["height"].as_u64().unwrap()
    }

    /// What somebody's program needs to know to use this node.
    pub fn settings(&self, name: &str) -> OmbreSettings {
        OmbreSettings {
            wallet_program: program("ombre-wallet-rpc"),
            node_port: self.port,
            node_login: None,
            network: Network::Regtest,
            signers: Vec::new(),
            algorand: Vec::new(),
            proxy: None,
            folder: self.folder.join(name),
            ports: 25000..=25999,
        }
    }

    /// Somebody who uses this node, with a wallet. If there is none yet, it is made.
    pub fn user(&self, name: &str) -> OmbreNodes {
        user_with(self.settings(name))
    }
}

/// Somebody with these settings, and with a wallet.
pub fn user_with(settings: OmbreSettings) -> OmbreNodes {
    let has_wallet = settings.folder.join("own/wallets/wallet.keys").exists();
    let mut nodes = OmbreNodes::start(settings).unwrap();
    if has_wallet {
        nodes.open_wallet("wallet", "a password").unwrap();
    } else {
        nodes.create_wallet("wallet", "a password").unwrap();
    }
    nodes
}
