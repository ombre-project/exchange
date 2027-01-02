// SPDX-License-Identifier: BSD-3-Clause
//! The contract on Algorand in which Ombre's checkpoint signers vote. Nobody can change it or take back a decision, and
//! everybody can read it.
//!
//! Somebody who has stolen enough keys of the signers, and who controls everything that the user's node gets to see, could
//! sign a false checkpoint for this user alone. So a checkpoint counts only if the contract names it, too.

use crate::checkpoint::{Checkpoint, SignerList};
use crate::rpc::Server;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use std::time::{Duration, Instant};
use swap_engine::NoAnswer;

const TIMEOUT: Duration = Duration::from_secs(20);
/// After an answer that does not help, nobody is asked again before this time is over.
const PAUSE: Duration = Duration::from_secs(5);

/// The first version of the contract knows nothing of bonds. It belongs to the first list of the testnet.
const FIRST_VERSION: u64 = 782_320_480;
/// A vote: the height and the hash of a block.
const VOTE: usize = 8 + 32;

/// The servers that can read the contract, and what they have said.
pub(crate) struct Algorand {
    servers: Vec<Server>,
    /// The last checkpoint that the contract has confirmed.
    confirmed: Option<Checkpoint>,
    /// Why it has not confirmed the last one that it was asked about, and since when.
    refused: Option<(Instant, NoAnswer)>,
}

impl Algorand {
    /// Each source is the URL of a node of Algorand. If the node wants a key, a header follows: `URL NAME: KEY`.
    pub(crate) fn new(sources: &[String], proxy: Option<u16>) -> Result<Self, NoAnswer> {
        let servers = sources.iter().map(|source| {
            let (url, header) = match source.split_once(' ') {
                None => (&**source, None),
                Some((url, header)) => {
                    let header = header.split_once(':');
                    let (name, key) =
                        header.ok_or(NoAnswer(format!("{url}: only `NAME: KEY` can follow it")))?;
                    (url, Some((name.trim(), key.trim())))
                }
            };
            let server = Server::through(proxy, url, "", None, TIMEOUT)?;
            match header {
                None => Ok(server),
                Some((name, key)) => server.with_key(name, key),
            }
        });
        Ok(Self {
            servers: servers.collect::<Result<_, _>>()?,
            confirmed: None,
            refused: None,
        })
    }

    /// Makes sure that this checkpoint is the last decision in the contract of these signers, or the one before it.
    pub(crate) fn confirm(&mut self, list: &SignerList, checkpoint: Checkpoint) -> Result<(), NoAnswer> {
        // A decision is for good, so nobody has to be asked twice.
        if self.servers.is_empty() || self.confirmed == Some(checkpoint) {
            return Ok(());
        }
        if let Some((since, why)) = &self.refused
            && since.elapsed() < PAUSE
        {
            return Err(why.clone());
        }
        let result = self.ask(list, checkpoint);
        match &result {
            Ok(()) => (self.confirmed, self.refused) = (Some(checkpoint), None),
            Err(why) => self.refused = Some((Instant::now(), why.clone())),
        }
        result
    }

    /// One server is enough, because it can only keep a swap from going on. If there are more, two must say the same.
    fn ask(&mut self, list: &SignerList, checkpoint: Checkpoint) -> Result<(), NoAnswer> {
        let needed = self.servers.len().min(2);
        let (mut confirmed, mut problem) = (0, NoAnswer(String::new()));
        for server in &mut self.servers {
            match decisions(server, list) {
                Ok(last) if last.contains(&checkpoint) => confirmed += 1,
                Ok([last, before]) => {
                    problem = server.error(format!(
                        "the contract of the signers does not confirm the checkpoint of your Ombre node at block {}. \
                         It names block {} and before that block {}. If this goes on, your node is cut off from others",
                        checkpoint.height, last.height, before.height
                    ))
                }
                Err(error) => problem = error,
            }
            if confirmed == needed {
                return Ok(());
            }
        }
        Err(problem)
    }
}

/// The last decision in the contract of these signers, and the one before it.
fn decisions(server: &mut Server, list: &SignerList) -> Result<[Checkpoint; 2], NoAnswer> {
    let answer = server.get(&format!("/v2/applications/{}", list.app_id))?;
    let entry = |name: &str| {
        let name = BASE64_STANDARD.encode(name);
        let mut entries = answer["params"]["global-state"].as_array()?.iter();
        let entry = entries.find(|entry| entry["key"] == name)?;
        BASE64_STANDARD.decode(entry["value"]["bytes"].as_str()?).ok()
    };
    // The key of each signer, and since the second version whether he is without a bond
    let mut signers = list.signers.iter().enumerate();
    let same = signers.all(|(place, signer)| {
        let mut expected = signer.key.to_vec();
        if list.app_id != FIRST_VERSION {
            expected.push(signer.exempt.into());
        }
        entry(&place.to_string())
            .is_some_and(|found| found.len() == expected.len() + VOTE && found.starts_with(&expected))
    });
    if answer["id"] != list.app_id || !same || entry(&list.signers.len().to_string()).is_some() {
        return Err(server.error("this is not the contract of Ombre's checkpoint signers"));
    }
    let last = entry("latest").unwrap_or_default();
    match last.as_chunks::<VOTE>() {
        ([last, before], []) => Ok([last, before].map(decision)),
        _ => Err(server.error("the contract of Ombre's checkpoint signers names no decision")),
    }
}

/// Algorand writes numbers with the highest byte first.
fn decision(vote: &[u8; VOTE]) -> Checkpoint {
    Checkpoint {
        height: u64::from_be_bytes(core::array::from_fn(|i| vote[i])),
        hash: core::array::from_fn(|i| vote[8 + i]),
    }
}

#[cfg(test)]
mod tests;
