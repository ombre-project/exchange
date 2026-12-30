// SPDX-License-Identifier: BSD-3-Clause
//! Keys that follow from the user's Ombre wallet. So the 25 words of that wallet are enough to have all of them again.
//!
//! Nobody can compute the way back, so a key that somebody finds out says nothing about the wallet or the other keys.

use crate::hash::{Word, keccak256, number, tag};
use zeroize::Zeroizing;

/// The secret key of the user's account with this number on the EVM chains. `spend_key` is the secret spend key of the
/// wallet, as Ombre writes it.
pub fn account_key(spend_key: &Word, account: u32) -> Zeroizing<Word> {
    const NAME: Word = tag("Ombre Exchange v1 account");
    Zeroizing::new(keccak256(&[NAME, *spend_key, number(account.into())]))
}

/// The key for the copy of the journal.
pub fn backup_key(spend_key: &Word) -> Zeroizing<Word> {
    const NAME: Word = tag("Ombre Exchange v1 backup");
    Zeroizing::new(keccak256(&[NAME, *spend_key]))
}
