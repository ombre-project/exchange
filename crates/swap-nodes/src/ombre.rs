// SPDX-License-Identifier: BSD-3-Clause
//! The user's own Ombre node, the user's wallet, and the wallets for the joint addresses.

use crate::abi::keccak256;
use crate::rpc::{Failure, Server, hex};
use crate::wallet::{OmbreSettings, Wallet};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};
use swap_engine::*;
use swap_keys::{JointSpendKey, Word};

const NODE_TIMEOUT: Duration = Duration::from_secs(60);
const SAVING_LIMIT: Duration = Duration::from_secs(60);
/// Ombre lets nobody spend a younger output. After as many blocks, everybody counts a transaction as certain.
const CERTAIN: u64 = 10;
/// How much of the balance stays for the fee of a payment.
const FEE_RESERVE: u64 = 100_000_000;
/// An output that nobody can spend for more blocks than this does not count.
const FAR_AWAY: u64 = 100;

/// The user's own Ombre node and wallets.
pub struct OmbreNodes {
    node: Server,
    /// The user's wallet for swaps.
    own: Wallet,
    /// A wallet for a joint address. It is another one for each swap.
    joint: Wallet,
    /// The joint address whose wallet is open, and whether that has the spend key.
    open: Option<(String, bool)>,
    /// Payments whose coins are spent in another transaction, and the height at which this program noticed it.
    spent: BTreeMap<Word, u64>,
    /// The login for the node. A wallet has to be told after it was opened.
    node_login: Option<(String, Value)>,
}

impl OmbreNodes {
    /// Starts two wallet programs. They end together with this program, however it ends.
    pub fn start(settings: OmbreSettings) -> Result<Self, NoAnswer> {
        let own = Wallet::start(&settings, "own", true)?;
        // The OMB at a joint address must stay within reach, whatever Ombre undoes.
        let joint = Wallet::start(&settings, "joint", false)?;
        let url = format!("http://127.0.0.1:{}", settings.node_port);
        let login = settings.node_login.as_ref().map(|login| {
            let password = Value::from(login.password.as_str());
            (login.user.clone(), password)
        });
        Ok(Self {
            node: Server::new(&url, "/json_rpc", settings.node_login, NODE_TIMEOUT)?,
            own,
            joint,
            open: None,
            spent: BTreeMap::new(),
            node_login: login,
        })
    }

    /// Opens the user's wallet with this name, which must be in the folder `own/wallets`.
    pub fn open_wallet(&mut self, name: &str, password: &str) -> Result<(), NoAnswer> {
        let wallet = json!({"filename": name, "password": password});
        let end = Instant::now() + SAVING_LIMIT;
        while let Err(failure) = self.own.call("open_wallet", wallet.clone()) {
            // When this program was killed, its old wallet programs need a moment to save everything and to end.
            if !in_use(&failure) || Instant::now() > end {
                return Err(failure.into());
            }
            sleep(Duration::from_millis(100));
        }
        prepare(&mut self.own, &self.node, &self.node_login)
    }

    /// Makes a new wallet with this name for the user, and opens it.
    pub fn create_wallet(&mut self, name: &str, password: &str) -> Result<(), NoAnswer> {
        let wallet = json!({"filename": name, "password": password, "language": "English"});
        self.own.call("create_wallet", wallet)?;
        prepare(&mut self.own, &self.node, &self.node_login)
    }

    /// The main address of the user's wallet.
    pub fn address(&mut self) -> Result<String, NoAnswer> {
        let address = self.own.call("get_address", json!({"account_index": 0}))?;
        Ok(text(&address, "address")?.into())
    }

    fn height(&mut self) -> Result<u64, NoAnswer> {
        let info = self.node.call("get_info", json!({}))?;
        number(&info, "height")
    }

    /// Reads all new blocks into the wallet for the joint address, and gives the height of both. Without this check, a
    /// wallet would still show what Ombre has undone in the meantime.
    fn follow(&mut self) -> Result<u64, NoAnswer> {
        let before = self.height()?;
        self.joint.call("refresh", json!({}))?;
        let height = number(&self.joint.call("get_height", json!({}))?, "height")?;
        if !(before..=self.height()?).contains(&height) {
            return Err(self.joint.error("the wallet has other blocks than the node"));
        }
        Ok(height)
    }

    /// Opens the wallet for a joint address, or makes it. Without the spend key, it can only watch.
    fn open(&mut self, watch: &Watch<'_>, key: Option<&JointSpendKey>) -> Result<(), NoAnswer> {
        let full = key.is_some();
        if self
            .open
            .as_ref()
            .is_some_and(|(open, has_key)| open == watch.address && (*has_key || !full))
        {
            return Ok(());
        }
        self.open = None;
        let view_key = watch.joint.view_key().to_bytes();
        let spend_key = key.map(JointSpendKey::to_bytes);
        let name = format!("{}-{}", if full { "full" } else { "watch" }, watch.address);
        // The password follows from the most secret key in the file, so it needs no place of its own.
        let secret = spend_key.as_ref().unwrap_or(&view_key);
        let password = hex(&keccak256(&[b"Ombre Exchange wallet file", &secret[..]].concat()));

        if self.joint.has(&name) {
            let existing = json!({"filename": name, "password": password});
            match self.joint.call("open_wallet", existing) {
                Ok(_) => {}
                Err(failure @ Failure::Refused { .. }) if !in_use(&failure) => {
                    self.joint.delete(&name)?; // it is damaged, but its keys are in the journal
                }
                Err(failure) => return Err(failure.into()),
            }
        }
        if !self.joint.has(&name) {
            let mut wallet = json!({
                "filename": name,
                "password": password,
                "address": watch.address,
                "viewkey": hex(&*view_key),
                "restore_height": watch.from_height,
            });
            if let Some(spend_key) = &spend_key {
                wallet["spendkey"] = hex(&**spend_key).into();
            }
            self.joint.call("generate_from_keys", wallet)?;
        }
        prepare(&mut self.joint, &self.node, &self.node_login)?;
        let address = self.joint.call("get_address", json!({"account_index": 0}))?;
        if address["address"] != watch.address {
            return Err(self.joint.error("the wallet has another address"));
        }
        self.open = Some((watch.address.into(), full));
        Ok(())
    }

    /// Everything that has arrived at the joint address.
    fn outputs(&mut self, height: u64) -> Result<Vec<Output>, NoAnswer> {
        let all = json!({"transfer_type": "all", "account_index": 0});
        let outputs = self.joint.call("incoming_transfers", all)?;
        let wanted = json!({"in": true, "pool": true, "account_index": 0});
        let transactions = self.joint.call("get_transfers", wanted)?;
        let by_hash = list(&transactions, "in").iter();
        let by_hash: BTreeMap<_, _> = by_hash.map(|one| (one["txid"].as_str(), one)).collect();
        let mut found = Vec::new();
        for output in list(&outputs, "transfers") {
            let transaction = by_hash.get(&output["tx_hash"].as_str());
            let transaction = *transaction.ok_or(self.joint.error("an output without its transaction"))?;
            let after = height.checked_sub(number(output, "block_height")? + 1);
            let after = after.ok_or(self.joint.error("an output in a block that does not exist"))?;
            found.push(Output {
                incoming: Incoming {
                    amount: number(output, "amount")?,
                    unlock_time: number(transaction, "unlock_time")?,
                    coinbase: transaction["type"] == "block",
                    blocks_after: Some(u32::try_from(after).unwrap_or(u32::MAX)),
                },
                spent: output["spent"] == true,
                unlocked: output["unlocked"] == true,
            });
        }
        for transaction in list(&transactions, "pool") {
            for amount in list(transaction, "amounts") {
                found.push(Output {
                    incoming: Incoming {
                        amount: amount.as_u64().ok_or(self.joint.error("no amount"))?,
                        unlock_time: number(transaction, "unlock_time")?,
                        coinbase: false,
                        blocks_after: None,
                    },
                    spent: false,
                    unlocked: false,
                });
            }
        }
        Ok(found)
    }
}

/// An output at the joint address.
struct Output {
    incoming: Incoming,
    spent: bool,
    unlocked: bool,
}

/// Whether another wallet program has the same wallet open.
fn in_use(failure: &Failure) -> bool {
    matches!(failure, Failure::Refused { message, .. } if message.contains("by another wallet program"))
}

/// Prepares a wallet that was just opened. It reads new blocks only when this program wants that.
fn prepare(wallet: &mut Wallet, node: &Server, login: &Option<(String, Value)>) -> Result<(), NoAnswer> {
    if let Some((user, password)) = login {
        let node = json!({
            "address": node.url(),
            "username": user,
            "password": password,
            "trusted": true,
            "ssl_support": "disabled",
        });
        wallet.call("set_daemon", node)?;
    }
    wallet.call("auto_refresh", json!({"enable": false}))?;
    Ok(())
}

/// A list in an answer. Ombre's programs leave out empty ones.
fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().map_or(&[], Vec::as_slice)
}

fn number(value: &Value, name: &str) -> Result<u64, NoAnswer> {
    value[name]
        .as_u64()
        .ok_or(NoAnswer(format!("Ombre's answer has no number `{name}`")))
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, NoAnswer> {
    value[name]
        .as_str()
        .ok_or(NoAnswer(format!("Ombre's answer has no text `{name}`")))
}

fn word(digits: &str) -> Result<Word, NoAnswer> {
    crate::abi::word_in(&format!("0x{digits}").into()).ok_or(NoAnswer("Ombre's answer has no hash".into()))
}

impl Ombre for OmbreNodes {
    fn node(&mut self) -> Result<OmbreNode, NoAnswer> {
        let info = self.node.call("get_info", json!({}))?;
        // A node that has not finished can ask a stranger's node instead.
        if info["was_bootstrap_ever_used"] == true || info["untrusted"] == true {
            return Err(NoAnswer(
                "the Ombre node passes on the answers of another node".into(),
            ));
        }
        let first = self
            .node
            .call("get_block_header_by_height", json!({"height": 0}))?;
        Ok(OmbreNode {
            nettype: text(&info, "nettype")?.into(),
            genesis: word(text(&first["block_header"], "hash")?)?,
            height: number(&info, "height")?,
            synchronized: info["synchronized"] == true,
        })
    }

    fn new_address(&mut self) -> Result<String, NoAnswer> {
        let address = self.own.call(
            "create_address",
            json!({"account_index": 0, "label": "Ombre Exchange"}),
        )?;
        self.own.call("store", json!({}))?;
        Ok(text(&address, "address")?.into())
    }

    fn balance(&mut self) -> Result<u64, NoAnswer> {
        self.own.call("refresh", json!({}))?;
        let balance = self.own.call("get_balance", json!({"account_index": 0}))?;
        Ok(number(&balance, "unlocked_balance")?.saturating_sub(FEE_RESERVE))
    }

    fn prove_reserve(&mut self, amount: u64, message: &str) -> Result<Reserve, NoAnswer> {
        let address = self.address()?;
        let wanted = json!({"all": false, "account_index": 0, "amount": amount, "message": message});
        let proof = self.own.call("get_reserve_proof", wanted)?;
        Ok(Reserve {
            address,
            proof: text(&proof, "signature")?.into(),
        })
    }

    fn check_reserve(&mut self, reserve: &Reserve, message: &str) -> Result<u64, NoAnswer> {
        let proof = json!({"address": reserve.address, "message": message, "signature": reserve.proof});
        match self.own.call("check_reserve_proof", proof) {
            Ok(result) if result["good"] == true => {
                Ok(number(&result, "total")?.saturating_sub(number(&result, "spent")?))
            }
            Ok(_) => Ok(0),
            // Everything else that is wrong with a proof is an error, too.
            Err(Failure::Refused { message, .. }) if !message.contains("daemon") => Ok(0),
            Err(failure) => Err(failure.into()),
        }
    }

    fn incoming(&mut self, watch: &Watch<'_>) -> Result<Vec<Incoming>, NoAnswer> {
        self.open(watch, None)?;
        let height = self.follow()?;
        Ok(self
            .outputs(height)?
            .into_iter()
            .map(|output| output.incoming)
            .collect())
    }

    fn make_payment(&mut self, address: &str, amount: u64) -> Result<Payment, NoAnswer> {
        self.own.call("refresh", json!({}))?;
        let transfer = json!({
            "destinations": [{"address": address, "amount": amount}],
            "account_index": 0,
            "do_not_relay": true,
            "get_tx_metadata": true,
        });
        let made = self.own.call("transfer", transfer)?;
        // This is all that is needed to send it later, with this wallet or with the same one after a restart.
        let data = json!({
            "metadata": text(&made, "tx_metadata")?,
            "key_images": made["spent_key_images"]["key_images"],
        });
        Ok(Payment {
            txid: word(text(&made, "tx_hash")?)?,
            data: data.to_string().into_bytes(),
        })
    }

    fn send_payment(&mut self, payment: &Payment) -> Result<Sending, NoAnswer> {
        let known = json!({"txs_hashes": [hex(&payment.txid)], "prune": true});
        let known = self.node.post("/get_transactions", &known)?;
        if known["status"] != "OK" {
            return Err(NoAnswer(
                "the Ombre node does not tell whether it knows a transaction".into(),
            ));
        }
        if !list(&known, "txs").is_empty() {
            return Ok(Sending::Sent);
        }
        let data: Value = serde_json::from_slice(&payment.data)
            .map_err(|error| NoAnswer(format!("the saved payment cannot be read: {error}")))?;
        let coins = self
            .node
            .post("/is_key_image_spent", &json!({"key_images": data["key_images"]}))?;
        // 0 means that a coin is not spent, 1 that it is spent in a block, and 2 in a transaction that is in no block.
        let spent = list(&coins, "spent_status");
        if coins["status"] != "OK" || spent.is_empty() {
            return Err(NoAnswer(
                "the Ombre node does not tell whether coins are spent".into(),
            ));
        }
        if spent.iter().any(|status| *status == 1) {
            let height = self.height()?;
            let since = *self.spent.entry(payment.txid).or_insert(height);
            if height >= since + CERTAIN {
                return Ok(Sending::Impossible);
            }
        } else {
            self.spent.remove(&payment.txid);
        }
        if spent.iter().any(|status| *status != 0) {
            return Err(NoAnswer(
                "the coins of the OMB payment are spent in another transaction".into(),
            ));
        }
        self.own.call("relay_tx", json!({"hex": data["metadata"]}))?;
        Ok(Sending::Sent)
    }

    fn collect(
        &mut self,
        watch: &Watch<'_>,
        key: &JointSpendKey,
        to: &str,
    ) -> Result<Option<Word>, NoAnswer> {
        self.open(watch, Some(key))?;
        let height = self.follow()?;
        let wanted = json!({"out": true, "pending": true, "account_index": 0});
        let sent = self.joint.call("get_transfers", wanted)?;
        let mut swept = 0u64;
        for transaction in list(&sent, "out") {
            swept = swept.saturating_add(number(transaction, "amount")?);
        }
        // Whoever knows the address can send something small there at any time. That must not keep the swap open.
        let matters = |amount: u64| amount > swept / 100;
        let outputs = self.outputs(height)?;
        let left = |wanted: &dyn Fn(&Output) -> bool| -> u64 {
            let left = outputs.iter().filter(|output| !output.spent && wanted(output));
            left.fold(0u64, |sum, output| sum.saturating_add(output.incoming.amount))
        };
        if matters(left(&|output| output.unlocked)) {
            let sweep = json!({"address": to, "account_index": 0, "subaddr_indices_all": true});
            self.joint.call("sweep_all", sweep)?;
            return Ok(None);
        }
        let soon = |output: &Output| output.incoming.unlock_time <= height + FAR_AWAY;
        if !list(&sent, "pending").is_empty() || matters(left(&soon)) {
            return Ok(None);
        }
        let mut last = None;
        for transaction in list(&sent, "out") {
            if number(transaction, "height")? + CERTAIN >= height {
                return Ok(None);
            }
            last = Some(word(text(transaction, "txid")?)?);
        }
        Ok(last)
    }
}
