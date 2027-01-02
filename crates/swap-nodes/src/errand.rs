// SPDX-License-Identifier: BSD-3-Clause
//! What the user does with the accounts apart from the swaps, as transactions.

use crate::abi::{self, Data};
use crate::book::{ETH, amount, balance};
use crate::ethereum::tip;
use crate::evm::EvmNodes;
use crate::source::{Read, Source};
use crate::tx::Transaction;
use swap_engine::*;
use swap_keys::{EvmAddress, Word};

/// The deterministic deployment proxy: <https://github.com/Arachnid/deterministic-deployment-proxy>. It is at the same
/// address on most chains, and it puts every contract at an address that follows from its code.
pub const CREATE2_PROXY: EvmAddress =
    *b"\x4e\x59\xb4\x48\x47\xb3\x79\x57\x85\x88\x92\x0c\xa7\x8f\xbf\x26\xc0\xb4\x95\x6c";

/// What an account has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvmAccount {
    /// Its ETH.
    pub eth: u128,
    /// How much it has of each asset that was asked for, in the same order.
    pub assets: Vec<u128>,
}

impl EvmNodes {
    /// Reads what an account has on the chain of the swaps.
    pub fn balances(&mut self, account: &EvmAddress, assets: &[EvmAddress]) -> Result<EvmAccount, NoAnswer> {
        let mut reads = vec![Read::Eth(*account)];
        reads.extend(assets.iter().map(|asset| balance(asset, *account)));
        let values = self.read_newest(&reads)?;
        let mut values = values.iter().map(|words| amount(words.first()));
        Ok(EvmAccount {
            eth: values.next().unwrap_or(0),
            assets: values.collect(),
        })
    }

    /// Whether there is a contract at this address of the chain of the swaps.
    pub fn has_contract(&mut self, address: &EvmAddress) -> Result<bool, NoAnswer> {
        let values = self.read_newest(&[Read::Contract(*address)])?;
        Ok(values.iter().any(|words| !words.is_empty()))
    }
}

/// Where the transaction goes, and its data.
fn call(errand: &Errand) -> (EvmAddress, Vec<u8>) {
    match &errand.task {
        Task::SendEth { to, .. } => (*to, Vec::new()),
        Task::SendToken { token, to, amount } => {
            let data = Data::new("transfer(address,uint256)").address(to).number(*amount);
            (*token, data.end())
        }
        // The salt is 0.
        Task::Create { code } => (CREATE2_PROXY, [&[0; 32], &code[..]].concat()),
        Task::Mint { token, amount } => {
            let data = Data::new("mint(address,uint256)")
                .address(&errand.account)
                .number(*amount);
            (*token, data.end())
        }
    }
}

/// Lets the nodes try the errand, and gives half as much gas again as they need for it. There is no secret in it.
pub(crate) fn gas(nodes: &mut EvmNodes, errand: &Errand) -> Result<u64, NoAnswer> {
    let (to, data) = call(errand);
    let value = match errand.task {
        Task::SendEth { amount, .. } => amount.unwrap_or(1),
        _ => 0,
    };
    let no_eth = matches!(&errand.task, Task::SendEth { to, .. } | Task::SendToken { to, .. } if *to == ETH);
    if no_eth {
        return Err(NoAnswer("nobody has the address 0".into()));
    }
    if errand.on_ethereum {
        if !matches!(errand.task, Task::SendEth { .. }) {
            return Err(NoAnswer("only ETH can be sent on Ethereum".into()));
        }
        let gas = nodes
            .ethereum()?
            .source()
            .estimate(&errand.account, &to, value, &data)?;
        return Ok(gas.saturating_add(gas / 2));
    }
    // A call of an address without a contract does nothing, and nobody would notice.
    if !data.is_empty() && !nodes.has_contract(&to)? {
        let address = abi::hex(&to);
        return Err(NoAnswer(format!(
            "there is no contract at {address} on this chain"
        )));
    }
    let mut most = Err(NoAnswer(String::new()));
    for source in nodes.sources() {
        match (source.estimate(&errand.account, &to, value, &data), &most) {
            (Ok(gas), Ok(other)) if gas <= *other => {}
            (Err(_), Ok(_)) => {}
            (result, _) => most = result,
        }
    }
    most.map(|gas| gas.saturating_add(gas / 2))
}

pub(crate) fn transaction(nodes: &mut EvmNodes, order: &ErrandOrder<'_>) -> Result<Transaction, NoAnswer> {
    let (to, data) = call(order.errand);
    let (chain_id, tip) = if order.errand.on_ethereum {
        (nodes.ethereum()?.chain_id(), tip(order.max_fee))
    } else {
        (nodes.profile().chain_id, 0) // as for the transactions of a swap
    };
    Ok(Transaction {
        chain_id,
        nonce: order.nonce,
        tip,
        max_fee: order.max_fee,
        gas_limit: order.gas_limit,
        to,
        value: order.eth,
        data,
    })
}

/// Whether one of these transactions is in a block and has worked. If none of them is in one, another program has used
/// the account. On the chain of the swaps, two sources must say the same: one alone may be behind, or lie.
pub(crate) fn worked(nodes: &mut EvmNodes, errand: &Errand, transactions: &[Word]) -> Result<bool, NoAnswer> {
    let (sources, needed): (Vec<&mut Source>, _) = if errand.on_ethereum {
        (vec![nodes.ethereum()?.source()], 1)
    } else {
        (nodes.sources().iter_mut().collect(), 2)
    };
    let mut answers = Vec::new();
    for source in sources {
        if let Ok(receipts) = source.receipts(transactions) {
            let status = receipts
                .iter()
                .find_map(|receipt| abi::quantity(&receipt["status"]));
            answers.push(status);
            if answers.iter().filter(|other| **other == status).count() >= needed {
                return Ok(status == Some(1));
            }
        }
    }
    Err(NoAnswer(
        "nobody tells for certain what has become of the transaction".into(),
    ))
}
