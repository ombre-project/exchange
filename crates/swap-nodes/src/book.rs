// SPDX-License-Identifier: BSD-3-Clause
//! Everything that one source shows about one escrow. The contract stores only its state. The terms, the secret that
//! was published, and whether the payment went out are in its events.

use crate::abi::{self, Data};
use crate::source::{Block, Read, Source};
use serde_json::json;
use swap_engine::{EscrowState, NoAnswer, Place, Snapshot};
use swap_keys::{EscrowTerms, EvmAddress, Role, Word};

/// The asset 0 stands for ETH.
pub(crate) const ETH: EvmAddress = [0; 20];

/// The address and the terms of an escrow, as the factory announces them.
type Opening = (EvmAddress, EscrowTerms);

/// What one source has shown about one escrow. All of it comes from final blocks, so nobody can undo it any more. Only
/// `opened` is no more than a hint.
#[derive(Clone, Default)]
pub(crate) struct Book {
    /// When the escrow was opened, and the first and the last block with this time.
    opened: Option<(u64, (u64, u64))>,
    opening: Option<Opening>,
    /// All events of the escrow up to this block are known.
    searched: u64,
    secret: Option<Word>,
    paid_out: bool,
    /// The first block in which the payment can have left the escrow: the one with the claim or refund, or the one
    /// after the last block in which it was still there.
    from: u64,
    /// The first block after which the escrow was empty, although no event says that it has paid.
    until: Option<u64>,
    /// The last block that was read, the factory in that look, and what they showed.
    last: Option<(Word, EvmAddress, Snapshot)>,
}

impl Book {
    /// Reads the escrow at a final block.
    pub(crate) fn at_final_block(
        &mut self,
        source: &mut Source,
        place: &Place<'_>,
        block: &Block,
    ) -> Result<Snapshot, NoAnswer> {
        if let Some((hash, factory, snapshot)) = &self.last
            && (*hash, *factory) == (block.hash, place.factory)
        {
            return Ok(snapshot.clone());
        }
        let snapshot = self.read(source, place, block, true)?;
        self.last = Some((block.hash, place.factory, snapshot.clone()));
        Ok(snapshot)
    }

    /// Reads the escrow at a block that can still be undone.
    pub(crate) fn at_new_block(
        &mut self,
        source: &mut Source,
        place: &Place<'_>,
        block: &Block,
    ) -> Result<Snapshot, NoAnswer> {
        let mut copy = self.clone();
        let snapshot = copy.read(source, place, block, false);
        self.opened = copy.opened;
        snapshot
    }

    fn read(
        &mut self,
        source: &mut Source,
        place: &Place<'_>,
        block: &Block,
        fixed: bool,
    ) -> Result<Snapshot, NoAnswer> {
        let mut snapshot = Snapshot {
            time: block.time,
            state: EscrowState::None,
            opened_at: 0,
            turn: None,
            balance: 0,
            opening: None,
            secret: None,
            paid_out: false,
            factory: false,
        };
        let mut reads = vec![Read::Call(place.factory, Data::new("IMPLEMENTATION()"))];
        if let Some((escrow, terms)) = place.escrow {
            reads.extend([
                Read::Call(escrow, Data::new("state()")),
                Read::Call(escrow, Data::new("openedAt()")),
                Read::Call(escrow, Data::new("turn(Terms)").terms(terms)),
                balance(&place.asset, escrow),
            ]);
        }
        let values = source.read(block, &reads)?;
        let implementation = values[0].first().and_then(abi::address);
        snapshot.factory = implementation == Some(swap_keys::implementation(&place.factory));
        let Some((escrow, terms)) = place.escrow else {
            return Ok(snapshot);
        };
        // As long as there is no contract, there are no words.
        let [state, opened_at, turn] = [1, 2, 3].map(|n| match values[n][..] {
            [] => Some(0),
            [word] => abi::number(&word),
            _ => None,
        });
        (snapshot.state, snapshot.turn) = match (state, turn) {
            (Some(0), Some(0)) => (EscrowState::None, None),
            (Some(1), Some(1)) => (EscrowState::Open, Some(Role::Buyer)),
            (Some(1), Some(2)) => (EscrowState::Open, Some(Role::Seller)),
            (Some(2), Some(1)) => (EscrowState::Ready, Some(Role::Buyer)),
            (Some(2), Some(2)) => (EscrowState::Ready, Some(Role::Seller)),
            (Some(3), Some(0)) => (EscrowState::Claimed, None),
            (Some(4), Some(0)) => (EscrowState::Refunded, None),
            _ => return Err(source.error("the escrow is in a state that does not exist")),
        };
        let opened_at = opened_at.and_then(|time| u64::try_from(time).ok());
        snapshot.opened_at = opened_at.ok_or(source.error("the escrow has no valid time"))?;
        snapshot.balance = amount(values[4].first());
        if snapshot.state == EscrowState::None {
            return Ok(snapshot);
        }

        snapshot.opening = Some(self.opening(source, place, terms, snapshot.opened_at, block)?);
        if matches!(snapshot.state, EscrowState::Claimed | EscrowState::Refunded) {
            // An empty escrow has usually paid out, but some sources show the event only later. So look for it again,
            // though only where it can be. The issuer of a token can take the payment away, too. Then there is no such
            // event, and that must not hide the secret from the other side.
            if let (false, Some(until)) = (self.paid_out, self.until)
                && self.from <= until
            {
                let searched = self.find(source, &escrow, self.from, until)?;
                if searched < until {
                    self.from = searched + 1; // these are too many blocks for one look
                }
            }
            self.search(source, &escrow, block)?;
            if self.secret.is_none() {
                *self = Self::default(); // the next look searches everything again
                return Err(source.error("the events do not fit the state of the escrow"));
            }
            (snapshot.secret, snapshot.paid_out) = (self.secret, self.paid_out);
            if snapshot.balance == 0 {
                self.until.get_or_insert(block.number);
            } else {
                (self.from, self.until) = (block.number + 1, None);
            }
        } else if fixed {
            self.searched = block.number; // nothing has happened until here
        }
        Ok(snapshot)
    }

    /// The event with which the factory announces an escrow in the same block in which it opens it.
    fn opening(
        &mut self,
        source: &mut Source,
        place: &Place<'_>,
        terms: &EscrowTerms,
        opened_at: u64,
        block: &Block,
    ) -> Result<Opening, NoAnswer> {
        if self.opened.is_some_and(|(at, _)| at != opened_at) {
            (self.opened, self.opening) = (None, None);
        }
        if let Some(opening) = &self.opening {
            return Ok(opening.clone());
        }
        // Usually, the last look has found these blocks already. But the chain may have undone them since then.
        if let Some((_, blocks)) = self.opened {
            self.opening = announcement(source, place, terms, blocks)?;
        }
        if self.opening.is_none() {
            let blocks = source.blocks_at(opened_at, block)?;
            self.opening = announcement(source, place, terms, blocks)?;
            self.opened = Some((opened_at, blocks));
        }
        self.opening
            .clone()
            .ok_or(source.error("the escrow is open, but the factory has not announced it"))
    }

    /// Looks for the events with which the escrow has ended, in all blocks that were not searched yet.
    fn search(&mut self, source: &mut Source, escrow: &EvmAddress, block: &Block) -> Result<(), NoAnswer> {
        let opened = self.opened.map_or(0, |(_, blocks)| blocks.0);
        let from = opened.max(self.searched + 1);
        if from > block.number {
            return Ok(());
        }
        self.searched = self.find(source, escrow, from, block.number)?;
        if self.searched < block.number {
            let left = block.number - self.searched;
            return Err(source.error(format!("{left} more blocks to search for the end of the escrow")));
        }
        Ok(())
    }

    /// Reads these events from the block `from` to the block `to`, and gives the last block that was searched.
    fn find(
        &mut self,
        source: &mut Source,
        escrow: &EvmAddress,
        from: u64,
        to: u64,
    ) -> Result<u64, NoAnswer> {
        let kinds = [
            "Claimed(uint256)",
            "Refunded(uint256)",
            "PaidOut(address,uint256)",
        ]
        .map(abi::event);
        let topics = json!([kinds.map(|kind| abi::hex(&kind))]);
        let (events, searched) = source.events(escrow, &topics, from, to)?;
        for event in events {
            match (event.topics.first(), &event.data[..]) {
                (Some(kind), _) if *kind == kinds[2] => self.paid_out = true,
                (Some(_), [secret]) => (self.secret, self.from) = (Some(*secret), event.block),
                _ => return Err(source.error("an event that cannot be read")),
            }
        }
        Ok(searched)
    }
}

fn announcement(
    source: &mut Source,
    place: &Place<'_>,
    terms: &EscrowTerms,
    (first, last): (u64, u64),
) -> Result<Option<Opening>, NoAnswer> {
    let kind = abi::event("Opened(bytes32,address,address,address,Terms)");
    let topics = json!([abi::hex(&kind), abi::hex(&terms.deal_id)]);
    let (events, _) = source.events(&place.factory, &topics, first, last)?;
    Ok(events.iter().find_map(|event| {
        let (escrow, terms) = event.data.split_first()?;
        Some((abi::address(escrow)?, abi::terms(terms)?))
    }))
}

/// How much of an asset somebody has.
pub(crate) fn balance(asset: &EvmAddress, owner: EvmAddress) -> Read {
    if *asset == ETH {
        Read::Eth(owner)
    } else {
        Read::Call(*asset, Data::new("balanceOf(address)").address(&owner))
    }
}

/// An amount. The largest one that this program knows is the largest `u128`.
pub(crate) fn amount(word: Option<&Word>) -> u128 {
    word.map_or(0, |word| abi::number(word).unwrap_or(u128::MAX))
}
