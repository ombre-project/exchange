// SPDX-License-Identifier: BSD-3-Clause
//! The user's own Ombre node, the user's wallet, and the wallets for the joint addresses.

use crate::abi::{bytes_in, keccak256};
use crate::algorand::Algorand;
use crate::checkpoint::{Signer, Signers};
use crate::rpc::{Failure, Server, hex};
use crate::wallet::{OmbreSettings, Wallet};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};
use swap_engine::*;
use swap_keys::{JointSpendKey, Word};
use zeroize::Zeroizing;

const NODE_TIMEOUT: Duration = Duration::from_secs(60);
const SAVING_LIMIT: Duration = Duration::from_secs(60);
/// Ombre lets nobody spend a younger output. After as many blocks, everybody counts a transaction as certain.
const CERTAIN: u64 = 10;
/// If the checkpoint signers are away, a day of blocks must do. Ombre's nodes undo a block only for a checkpoint once it
/// has 600 others on top and they have had it for ten hours. 600 blocks alone can come faster than that, a day of them
/// cannot, because the difficulty follows the last 720 blocks.
const FIRM: u64 = 1440;
/// How much of the balance stays for the fee of a payment.
const FEE_RESERVE: u64 = 100_000_000;
/// An output that nobody can spend for more blocks than this does not count.
const FAR_AWAY: u64 = 100;
/// An output of 0.01 OMB or less stays where it is. A normal fee is about 0.0015 OMB, so it is hardly worth one.
const DUST: u64 = 10_000_000;

/// The user's own Ombre node and wallets.
pub struct OmbreNodes {
    settings: OmbreSettings,
    node: Server,
    /// The user's wallet for swaps.
    own: Wallet,
    /// Its name and its password, once it is open.
    own_wallet: Option<(String, Zeroizing<String>)>,
    /// A wallet for a joint address. It is another one for each swap.
    joint: Wallet,
    /// The joint address whose wallet is open, and whether that has the spend key.
    open: Option<(String, bool)>,
    /// Payments whose coins are spent in another transaction, and the height at which this program noticed it.
    spent: BTreeMap<Word, u64>,
    /// The login for the node. A wallet has to be told after it was opened.
    node_login: Option<(String, Value)>,
    signers: Signers,
    algorand: Algorand,
    problems: Vec<String>,
}

impl OmbreNodes {
    /// Starts two wallet programs. They end together with this program, however it ends.
    pub fn start(settings: OmbreSettings) -> Result<Self, NoAnswer> {
        let signers = Signers::read(settings.network, &settings.signers)?;
        let algorand = Algorand::new(&settings.algorand, settings.proxy)?;
        let own = Wallet::start(&settings, "own", true)?;
        // The OMB at a joint address must stay within reach, whatever Ombre undoes.
        let joint = Wallet::start(&settings, "joint", false)?;
        let url = format!("http://127.0.0.1:{}", settings.node_port);
        let login = settings.node_login.as_ref().map(|login| {
            let password = Value::from(login.password.as_str());
            (login.user.clone(), password)
        });
        Ok(Self {
            node: Server::new(&url, "/json_rpc", settings.node_login.clone(), NODE_TIMEOUT)?,
            settings,
            own,
            own_wallet: None,
            joint,
            open: None,
            spent: BTreeMap::new(),
            node_login: login,
            signers,
            algorand,
            problems: Vec::new(),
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
        self.opened(name, password)
    }

    /// The user's wallet is open now.
    fn opened(&mut self, name: &str, password: &str) -> Result<(), NoAnswer> {
        prepare(&mut self.own, &self.node, &self.node_login)?;
        self.own_wallet = Some((name.into(), password.to_owned().into()));
        Ok(())
    }

    /// Starts the wallet programs again if they have ended by themselves. A swap may have to go on for days without the
    /// user.
    fn revive(&mut self) -> Result<(), NoAnswer> {
        if self.joint.is_gone() {
            self.open = None;
            self.joint = Wallet::start(&self.settings, "joint", false)?;
        }
        if self.own.is_gone() {
            self.own = Wallet::start(&self.settings, "own", true)?;
            if let Some((name, password)) = self.own_wallet.clone() {
                self.open_wallet(&name, &password)?;
            }
        }
        Ok(())
    }

    /// Makes a new wallet with this name for the user, and opens it.
    pub fn create_wallet(&mut self, name: &str, password: &str) -> Result<(), NoAnswer> {
        let wallet = json!({"filename": name, "password": password, "language": "English"});
        self.own.call("create_wallet", wallet)?;
        self.opened(name, password)
    }

    /// Makes the wallet again that belongs to these 25 words, and opens it. It cannot have any OMB before this block.
    pub fn restore_wallet(
        &mut self,
        name: &str,
        password: &str,
        words: &str,
        height: u64,
    ) -> Result<(), NoAnswer> {
        let wallet = json!({
            "filename": name,
            "password": password,
            "seed": words,
            "restore_height": height,
            "language": "English",
        });
        self.own.call("restore_deterministic_wallet", wallet)?;
        self.opened(name, password)
    }

    /// The 25 words from which everybody can make the user's wallet again.
    pub fn words(&mut self) -> Result<Zeroizing<String>, NoAnswer> {
        self.secret("mnemonic")
    }

    /// The secret spend key of the user's wallet. All its other keys follow from it.
    pub fn spend_key(&mut self) -> Result<Zeroizing<Word>, NoAnswer> {
        Ok(Zeroizing::new(word(&self.secret("spend_key")?)?))
    }

    fn secret(&mut self, name: &str) -> Result<Zeroizing<String>, NoAnswer> {
        let mut answer = self.own.call("query_key", json!({"key_type": name}))?;
        match answer["key"].take() {
            Value::String(key) => Ok(Zeroizing::new(key)),
            _ => Err(self.own.error("no key")),
        }
    }

    /// How much OMB the user's wallet has, and how much of that it can spend now.
    pub fn funds(&mut self) -> Result<(u64, u64), NoAnswer> {
        self.own.refresh()?;
        let balance = self.own.call("get_balance", json!({"account_index": 0}))?;
        Ok((
            number(&balance, "balance")?,
            number(&balance, "unlocked_balance")?,
        ))
    }

    /// Sends OMB from the user's wallet to somebody: this amount, or everything that can be spent now. Gives the
    /// transaction IDs.
    pub fn send_omb(&mut self, to: &str, amount: Option<u64>) -> Result<Vec<Word>, NoAnswer> {
        self.own.refresh()?;
        if let Some(amount) = amount {
            let transfer = json!({"destinations": [{"address": to, "amount": amount}], "account_index": 0});
            let sent = self.own.call("transfer", transfer)?;
            return Ok(vec![word(text(&sent, "tx_hash")?)?]);
        }
        let sweep = json!({"address": to, "account_index": 0, "subaddr_indices_all": true});
        let sent = self.own.call("sweep_all", sweep)?;
        let hashes = list(&sent, "tx_hash_list").iter().filter_map(Value::as_str);
        hashes.map(word).collect()
    }

    /// What did not work since the node was asked last about itself. The engine only knows that something did not.
    pub fn problems(&self) -> &[String] {
        &self.problems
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
        self.joint.refresh()?;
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
            let block = number(output, "block_height")?;
            let after = height.checked_sub(block + 1);
            let after = after.ok_or(self.joint.error("an output in a block that does not exist"))?;
            found.push(Output {
                incoming: Incoming {
                    amount: number(output, "amount")?,
                    unlock_time: number(transaction, "unlock_time")?,
                    coinbase: transaction["type"] == "block",
                    block: Some(InBlock {
                        height: block,
                        blocks_after: u32::try_from(after).unwrap_or(u32::MAX),
                    }),
                },
                key_image: output["key_image"].clone(),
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
                        block: None,
                    },
                    key_image: Value::Null,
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
    /// What identifies it when it is spent. Only a wallet with the spend key knows that.
    key_image: Value,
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

/// A node that has not finished can ask a stranger's node instead.
fn is_from_a_stranger(answer: &Value) -> bool {
    answer["was_bootstrap_ever_used"] == true || answer["untrusted"] == true
}

impl OmbreNodes {
    fn ask_node(&mut self) -> Result<OmbreNode, NoAnswer> {
        let info = self.node.call("get_info", json!({}))?;
        if is_from_a_stranger(&info) {
            return Err(NoAnswer(
                "the Ombre node passes on the answers of another node".into(),
            ));
        }
        // The node knows a chain with more work, but does not follow it, because that would undo too many blocks. Until
        // it is clear which of the two chains counts, an OMB payment on either of them proves nothing. Where there are
        // checkpoints, they decide that, and nobody can keep the swaps back by mining another chain.
        let refused = number(&info, "refused_height")?;
        if refused != 0 && self.signers.is_empty() {
            return Err(NoAnswer(format!(
                "the Ombre node refuses a chain with more work, up to height {refused}"
            )));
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

    /// The height of the last signed checkpoint, if everything about it is right.
    fn checkpoint(&mut self) -> Result<u64, NoAnswer> {
        // The answer is about the last block that is final for the node, and about the signers for that block.
        let answer = self.node.call("get_checkpoint", json!({}))?;
        let record = bytes_in(&format!("0x{}", text(&answer, "record")?).into()).unwrap_or_default();
        if record.is_empty() || is_from_a_stranger(&answer) {
            return Err(NoAnswer(
                "your node has none yet. With the option --no-notary, it never gets any".into(),
            ));
        }
        let signers = list(&answer, "signers");
        let counts = |place: usize, signer: &Signer| {
            let said = signers.get(place);
            said.is_some_and(|said| said["key"] == hex(&signer.key) && said["counts"] == true)
        };
        let (in_force, checkpoint) = self.signers.check(&record, counts)?;
        let (height, hash) = (checkpoint.height, hex(&checkpoint.hash));
        if answer["checkpoint_height"] != height
            || answer["height"] != height
            || answer["checkpoint_hash"] != hash
        {
            return Err(NoAnswer(
                "your node says different things about the last one".into(),
            ));
        }
        self.algorand.confirm(in_force, checkpoint)?;
        Ok(height)
    }

    fn look(&mut self, watch: &Watch<'_>) -> Result<Vec<Incoming>, NoAnswer> {
        self.open(watch, None)?;
        let height = self.follow()?;
        let outputs = self.outputs(height)?.into_iter();
        Ok(outputs.map(|output| output.incoming).collect())
    }

    /// Remembers why something brought no result.
    fn note<T>(&mut self, result: Result<T, NoAnswer>) -> Result<T, NoAnswer> {
        self.problems
            .extend(result.as_ref().err().map(|error| error.0.clone()));
        result
    }
}

impl Ombre for OmbreNodes {
    /// The engine asks this before everything else, so it is also the moment to look after the wallet programs, and to
    /// forget the old problems.
    fn node(&mut self) -> Result<OmbreNode, NoAnswer> {
        self.problems.clear();
        let result = self.revive().and_then(|()| self.ask_node());
        self.note(result)
    }

    fn fixed(&mut self) -> Result<Option<u64>, NoAnswer> {
        if self.signers.is_empty() {
            return Ok(None);
        }
        let result = self.checkpoint().map(Some);
        self.note(result.map_err(|error| NoAnswer(format!("Ombre's signed checkpoints: {}", error.0))))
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
        let (_, unlocked) = self.funds()?;
        Ok(unlocked.saturating_sub(FEE_RESERVE))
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
        let result = self.look(watch);
        self.note(result)
    }

    fn make_payment(&mut self, address: &str, amount: u64) -> Result<Payment, NoAnswer> {
        self.own.refresh()?;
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
        // As in the engine, first the checkpoint and then the wallet
        let fixed = self.fixed();
        self.open(watch, Some(key))?;
        let height = self.follow()?;
        let wanted = json!({"out": true, "pending": true, "account_index": 0});
        let sent = self.joint.call("get_transfers", wanted)?;
        let mut swept = 0u64;
        for transaction in list(&sent, "out") {
            swept = swept.saturating_add(number(transaction, "amount")?);
        }
        // Whoever knows the address can send something small there at any time. That must neither keep the swap open
        // nor get into the way of the rest. So each output goes on by itself, the largest one first, and what is not
        // worth it stays.
        let least = DUST.max(swept / 100);
        let outputs = self.outputs(height)?;
        let matters = |output: &&Output| !output.spent && output.incoming.amount > least;
        let now = outputs.iter().filter(matters).filter(|output| output.unlocked);
        if let Some(output) = now.max_by_key(|output| output.incoming.amount) {
            let sweep = json!({"address": to, "key_image": output.key_image});
            self.joint.call("sweep_single", sweep)?;
            return Ok(None);
        }
        let soon = |output: &Output| output.incoming.unlock_time <= height + FAR_AWAY;
        if !list(&sent, "pending").is_empty() || outputs.iter().filter(matters).any(soon) {
            return Ok(None);
        }
        // As long as Ombre can undo the transaction, the OMB may have to be sent on again.
        let is_certain = |block: u64| {
            let covered = match &fixed {
                Ok(fixed) => fixed.is_none_or(|fixed| block <= fixed),
                Err(_) => false,
            };
            block + if covered { CERTAIN } else { FIRM } < height
        };
        let mut last = None;
        for transaction in list(&sent, "out") {
            if !is_certain(number(transaction, "height")?) {
                return Ok(None);
            }
            last = Some(word(text(transaction, "txid")?)?);
        }
        Ok(last)
    }
}
