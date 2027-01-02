// SPDX-License-Identifier: BSD-3-Clause
//! Ombre's signed checkpoints: who signs them, and whether enough of these people have signed one.
//! `docs/SIGNED_CHECKPOINTS.md` in Ombre's source specifies them.
//!
//! The lists of the signers are part of this program. So the node cannot name others, and a node that somebody else has
//! replaced cannot make anything final.

use crate::abi;
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use swap_engine::NoAnswer;
use swap_keys::{Network, PublicShare, Word};

/// Every checkpoint needs so many signatures of signers without a bond.
const LEAST_EXEMPT: usize = 2;
/// The largest list with bonds.
const MOST_WITH_BONDS: usize = 8;

/// What a record begins with.
const MARK: &[u8] = b"OMBRNOT1";
/// The part that is signed: the mark, the numbers of the list and of the network, the height and the hash of the block,
/// and the same of the decision before.
const BODY: usize = 90;
/// The number of a signer and the signature.
const PART: usize = 1 + 64;

/// One of the people who sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signer {
    pub(crate) key: Word,
    /// Whether the signatures count without a bond.
    pub(crate) exempt: bool,
}

/// Everybody who signs, from one block on until the next list begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SignerList {
    number: u8,
    first_height: u64,
    /// The contract on Algorand in which they vote.
    pub(crate) app_id: u64,
    threshold: usize,
    pub(crate) signers: Vec<Signer>,
}

/// A block that the signers have decided on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    pub(crate) height: u64,
    pub(crate) hash: Word,
}

impl SignerList {
    /// Reads a list as Ombre writes it: `number:first_height:app_id:threshold:KEY,KEY,...`. In a list with bonds, the
    /// bond comes before the signers, and each of them is `KEY/exempt` or `KEY/ADDRESS/PROOF`.
    fn read(text: &str) -> Option<Self> {
        let fields: Vec<&str> = text.split(':').collect();
        let (first, bond, signers) = match fields[..] {
            [a, b, c, d, signers] => ([a, b, c, d], None, signers),
            [a, b, c, d, bond, signers] => ([a, b, c, d], Some(bond), signers),
            _ => return None,
        };
        let number = |text: &str| text.parse::<u64>().ok();
        let read = |text: &str| {
            let parts: Vec<&str> = text.split('/').collect();
            let (key, exempt) = match parts[..] {
                [key] if bond.is_none() => (key, true),
                [key, "exempt"] if bond.is_some() => (key, true),
                [key, _, _] if bond.is_some() => (key, false),
                _ => return None,
            };
            let key = abi::word_in(&format!("0x{key}").into())?;
            // Everything else is a mistake: nobody can have a secret key for it.
            PublicShare::from_bytes(&key).ok()?;
            Some(Signer { key, exempt })
        };
        let list = Self {
            number: number(first[0])?.try_into().ok()?,
            first_height: number(first[1])?,
            app_id: number(first[2])?,
            threshold: number(first[3])?.try_into().ok()?,
            signers: signers.split(',').map(read).collect::<Option<_>>()?,
        };
        let distinct = |(place, signer): (usize, &Signer)| {
            list.signers[..place].iter().all(|other| other.key != signer.key)
        };
        let exempt = list.signers.iter().filter(|signer| signer.exempt).count();
        // Those without a bond must be enough by themselves.
        let possible = list.threshold > 0
            && exempt >= list.threshold.max(LEAST_EXEMPT)
            && list.signers.iter().enumerate().all(distinct)
            && match bond {
                None => list.signers.len() <= u8::MAX.into(),
                Some(bond) => number(bond)? > 0 && list.signers.len() <= MOST_WITH_BONDS,
            };
        possible.then_some(list)
    }
}

/// All lists of one network, the oldest first.
#[derive(Debug)]
pub(crate) struct Signers {
    network: Network,
    pub(crate) lists: Vec<SignerList>,
}

impl Signers {
    pub(crate) fn read(network: Network, texts: &[String]) -> Result<Self, NoAnswer> {
        let lists: Option<Vec<_>> = texts.iter().map(|text| SignerList::read(text)).collect();
        let follow = |pair: &[SignerList]| {
            pair[0].number < pair[1].number && pair[0].first_height < pair[1].first_height
        };
        let lists = lists.filter(|lists| lists.windows(2).all(follow));
        let lists = lists.ok_or(NoAnswer("a list of checkpoint signers is wrong".into()))?;
        Ok(Self { network, lists })
    }

    /// Whether this network has no signers. Then there are no checkpoints either.
    pub(crate) fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// Checks a record, which is a checkpoint with its signatures. `counts` says whether the signature of a signer with
    /// a bond counts for this block. Only a node that has all blocks can know that, and only the user's own node is
    /// asked. Without its word, those without a bond must be enough.
    pub(crate) fn check(
        &self,
        record: &[u8],
        counts: impl Fn(usize, &Signer) -> bool,
    ) -> Result<(&SignerList, Checkpoint), NoAnswer> {
        let damaged = || NoAnswer("the signed checkpoint is damaged".into());
        let (body, signatures) = record.split_at_checked(BODY).ok_or_else(damaged)?;
        let (count, signatures) = signatures.split_first().ok_or_else(damaged)?;
        let whole = body.starts_with(MARK) && signatures.len() == usize::from(*count) * PART;
        let ascending = signatures.chunks(PART).is_sorted_by(|a, b| a[0] < b[0]);
        let height = number(body, 10);
        if !whole || !ascending || number(body, 50) >= height {
            return Err(damaged());
        }
        if body[9] != network(self.network) {
            return Err(NoAnswer(
                "the signed checkpoint belongs to another network".into(),
            ));
        }
        let in_force = self.lists.iter().rfind(|list| list.first_height <= height);
        let list = in_force
            .filter(|list| list.number == body[8])
            .ok_or(NoAnswer(format!(
                "the checkpoint at block {height} belongs to signer list {}, and this program expects another one. It \
                 may be too old",
                body[8]
            )))?;

        let (mut good, mut exempt) = (0, 0);
        for part in signatures.chunks(PART) {
            let (place, signature) = (usize::from(part[0]), &part[1..]);
            let Some(signer) = list.signers.get(place) else {
                continue;
            };
            if is_valid(&signer.key, body, signature) && (signer.exempt || counts(place, signer)) {
                good += 1;
                exempt += usize::from(signer.exempt);
            }
        }
        if good < list.threshold || exempt < LEAST_EXEMPT {
            return Err(NoAnswer(format!(
                "too few signatures count for the checkpoint at block {height}: {good}, and {exempt} of them are from \
                 signers without a bond"
            )));
        }
        let hash = core::array::from_fn(|i| body[18 + i]);
        Ok((list, Checkpoint { height, hash }))
    }
}

/// Whether this is a signature that Ombre's nodes accept, too. They also refuse a first half that is no usable point.
fn is_valid(key: &Word, body: &[u8], signature: &[u8]) -> bool {
    let first = signature.first_chunk().map(PublicShare::from_bytes);
    matches!(first, Some(Ok(_)))
        && UnparsedPublicKey::new(&ED25519, key)
            .verify(body, signature)
            .is_ok()
}

/// The number of a network inside a record.
fn network(network: Network) -> u8 {
    match network {
        Network::Mainnet => 0,
        Network::Testnet => 1,
        Network::Stagenet => 2,
        Network::Regtest => 3,
    }
}

/// The number of 8 bytes at this place, with the lowest byte first.
fn number(body: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| body[at + i]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use swap_engine::ChainProfile;

    /// The fields of every line of one kind in tests/vectors.txt, which a separate Python implementation wrote and
    /// checks. The number of lines is fixed, so that a cut-off file cannot pass.
    fn lines(kind: &str, count: usize) -> Vec<Vec<&'static str>> {
        let lines = include_str!("../../../tests/vectors.txt").lines();
        let lines = lines.filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '));
        let lines: Vec<Vec<&str>> = lines.map(|line| line.split(' ').collect()).collect();
        assert_eq!(lines.len(), count, "lines of kind {kind}");
        lines
    }

    fn read(network: Network, texts: &[&str]) -> Result<Signers, NoAnswer> {
        let texts: Vec<String> = texts.iter().map(ToString::to_string).collect();
        Signers::read(network, &texts)
    }

    /// The signers with this name in the vectors.
    pub(crate) fn signers(name: &str) -> Signers {
        let lines = lines("signers", 3);
        let line = lines.iter().find(|line| line[0] == name).unwrap();
        let networks = [
            Network::Mainnet,
            Network::Testnet,
            Network::Stagenet,
            Network::Regtest,
        ];
        let found = networks
            .into_iter()
            .find(|one| network(*one).to_string() == line[1]);
        read(found.unwrap(), &line[2..]).unwrap()
    }

    /// Checks the record in a line. The second field names the signers with a bond that count.
    fn check(line: &[&str]) -> Result<(u64, Checkpoint), String> {
        let record = abi::bytes_in(&format!("0x{}", line[2]).into()).unwrap();
        let signers = signers(line[0]);
        let counts = |place: usize, signer: &Signer| {
            assert!(!signer.exempt, "the node is asked only about signers with a bond");
            line[1].contains(&place.to_string())
        };
        let result = signers.check(&record, counts);
        result
            .map(|(list, checkpoint)| (list.app_id, checkpoint))
            .map_err(|error| error.0)
    }

    #[test]
    fn a_checkpoint_needs_enough_signatures_that_count() {
        for line in lines("checkpoint", 11) {
            let hash = abi::word_in(&format!("0x{}", line[4]).into()).unwrap();
            let checkpoint = Checkpoint {
                height: line[3].parse().unwrap(),
                hash,
            };
            assert_eq!(
                check(&line),
                Ok((line[5].parse().unwrap(), checkpoint)),
                "{line:?}"
            );
        }
        let few = |found| format!("too few signatures count for the checkpoint at block {found}");
        for line in lines("bad-checkpoint", 29) {
            let expected = match line[3] {
                "one-byte" | "only-the-body" => "damaged".into(),
                "the-same-signer-twice" | "not-in-order" | "not-above-the-one-before" => "damaged".into(),
                "a-byte-more" | "a-byte-less" | "another-mark" => "damaged".into(),
                "more-signatures-than-it-says" | "fewer-signatures-than-it-says" => "damaged".into(),
                "another-network" => "belongs to another network".into(),
                "the-next-list-too-early" => "block 995 belongs to signer list 2, and this program".into(),
                "the-old-list-too-late" => "block 1000 belongs to signer list 1, and this program".into(),
                "before-the-first-height" => "block 499 belongs to signer list 7".into(),
                "no-signature" | "another-block" | "the-keys-of-the-next-list" => few("995: 0, and 0 of"),
                "nobody-says-that-3-counts" | "only-4-counts" => few("500: 2, and 2 of them"),
                "one-without-a-bond" => few("500: 3, and 1 of them"),
                "nobody-without-a-bond" => few("500: 2, and 0 of them"),
                "two-signatures" if line[0] == "bonds" => few("500: 2, and 2 of them"),
                _ => few("995: 2, and 2 of them"),
            };
            let error = check(&line).unwrap_err();
            assert!(error.contains(&expected), "{}: {error}", line[3]);
        }
    }

    #[test]
    fn a_wrong_list_is_refused() {
        for line in lines("bad-signers", 22) {
            assert!(read(Network::Regtest, &line[1..]).is_err(), "{}", line[0]);
        }
        assert!(read(Network::Regtest, &[]).unwrap().is_empty());
    }

    #[test]
    fn the_lists_of_the_profiles_are_those_of_ombre() {
        let testnet = ChainProfile::ARBITRUM_SEPOLIA;
        assert_eq!(testnet.signers, &lines("signers", 3)[0][2..]);
        assert!(!read(testnet.network, testnet.signers).unwrap().is_empty());
        // Neither the mainnet nor a private network has any so far.
        for profile in [ChainProfile::ARBITRUM_ONE, ChainProfile::PRIVATE] {
            assert!(read(profile.network, profile.signers).unwrap().is_empty());
        }
    }
}
