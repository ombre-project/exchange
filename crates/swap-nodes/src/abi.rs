// SPDX-License-Identifier: BSD-3-Clause
//! The calls and events of the contracts, as bytes.

use serde_json::Value;
use sha3::{Digest, Keccak256};
use swap_keys::{EscrowTerms, EvmAddress, Word};

/// `Terms` in contracts/src/Terms.sol.
const TERMS: &str = "(address,address,address,uint256,bytes32,bytes32,uint32,uint32,bytes32)";

pub(crate) fn keccak256(bytes: &[u8]) -> Word {
    Keccak256::digest(bytes).into()
}

/// The first topic of an event. `Terms` stands for the struct.
pub(crate) fn event(signature: &str) -> Word {
    keccak256(signature.replace("Terms", TERMS).as_bytes())
}

/// The call of a function, made one parameter after the other.
pub(crate) struct Data(Vec<u8>);

impl Data {
    /// Begins the call of the function with this signature. `Terms` stands for the struct.
    pub(crate) fn new(signature: &str) -> Self {
        Self(event(signature)[..4].into())
    }

    pub(crate) fn word(mut self, word: &Word) -> Self {
        self.0.extend_from_slice(word);
        self
    }

    pub(crate) fn number(self, number: impl Into<u128>) -> Self {
        self.word(&word_of(number.into()))
    }

    pub(crate) fn address(self, address: &EvmAddress) -> Self {
        self.word(&core::array::from_fn(
            |i| if i < 12 { 0 } else { address[i - 12] },
        ))
    }

    pub(crate) fn terms(self, terms: &EscrowTerms) -> Self {
        self.address(&terms.buyer)
            .address(&terms.seller)
            .address(&terms.asset)
            .number(terms.amount)
            .word(&terms.buyer_key)
            .word(&terms.seller_key)
            .number(terms.t1)
            .number(terms.t2)
            .word(&terms.deal_id)
    }

    /// The last parameter, if it is `bytes`. In its place stands how far behind the first parameter it begins.
    pub(crate) fn last_bytes(self, bytes: &[u8]) -> Self {
        let begin = self.0.len() - 4 + 32;
        let mut data = self.number(begin as u64).number(bytes.len() as u64);
        data.0.extend_from_slice(bytes);
        data.0.resize((data.0.len() - 4).next_multiple_of(32) + 4, 0);
        data
    }

    pub(crate) fn end(self) -> Vec<u8> {
        self.0
    }

    pub(crate) fn hex(&self) -> String {
        hex(&self.0)
    }
}

pub(crate) fn word_of(number: u128) -> Word {
    let mut word = [0; 32];
    word[16..].copy_from_slice(&number.to_be_bytes());
    word
}

/// The `Terms` in the data of an event.
pub(crate) fn terms(words: &[Word]) -> Option<EscrowTerms> {
    let [
        buyer,
        seller,
        asset,
        amount,
        buyer_key,
        seller_key,
        t1,
        t2,
        deal_id,
    ] = words
    else {
        return None;
    };
    Some(EscrowTerms {
        buyer: address(buyer)?,
        seller: address(seller)?,
        asset: address(asset)?,
        amount: number(amount)?,
        buyer_key: *buyer_key,
        seller_key: *seller_key,
        t1: number(t1)?.try_into().ok()?,
        t2: number(t2)?.try_into().ok()?,
        deal_id: *deal_id,
    })
}

pub(crate) fn address(word: &Word) -> Option<EvmAddress> {
    word[..12]
        .iter()
        .all(|byte| *byte == 0)
        .then(|| core::array::from_fn(|i| word[i + 12]))
}

pub(crate) fn number(word: &Word) -> Option<u128> {
    let (high, low) = word.split_at(16);
    let small = high.iter().all(|byte| *byte == 0);
    small.then(|| u128::from_be_bytes(core::array::from_fn(|i| low[i])))
}

// ---------------------------------------------------------------------------------------------- As text

/// Bytes as Ethereum's programs write them: `0x` and hexadecimal digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("0x{digits}")
}

pub(crate) fn bytes_in(value: &Value) -> Option<Vec<u8>> {
    let digits = value.as_str()?.strip_prefix("0x")?;
    let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
    let digit = |c: u8| char::from(c).to_digit(16);
    let bytes = pairs
        .iter()
        .map(|[high, low]| Some((digit(*high)? << 4 | digit(*low)?) as u8));
    if rest.is_empty() { bytes.collect() } else { None }
}

/// The 32-byte words in some bytes, if there is nothing else.
pub(crate) fn words_in(value: &Value) -> Option<Vec<Word>> {
    let bytes = bytes_in(value)?;
    let (words, rest) = bytes.as_chunks::<32>();
    rest.is_empty().then(|| words.to_vec())
}

pub(crate) fn word_in(value: &Value) -> Option<Word> {
    bytes_in(value)?.try_into().ok()
}

pub(crate) fn address_in(value: &Value) -> Option<EvmAddress> {
    bytes_in(value)?.try_into().ok()
}

/// A number as Ethereum's programs write it: `0x` and hexadecimal digits, without zeros in front. Amounts that are too
/// large for this program become the largest one.
pub(crate) fn quantity(value: &Value) -> Option<u128> {
    let digits = value.as_str()?.strip_prefix("0x")?;
    let valid = (1..=64).contains(&digits.len()) && digits.bytes().all(|c| c.is_ascii_hexdigit());
    valid.then(|| u128::from_str_radix(digits, 16).unwrap_or(u128::MAX))
}

pub(crate) fn small_quantity(value: &Value) -> Option<u64> {
    quantity(value)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bytes_come_last_and_fill_whole_words() {
        for (length, words) in [(0, 0), (1, 1), (31, 1), (32, 1), (33, 2), (64, 2), (500, 16)] {
            let bytes = vec![0xee; length];
            let data = Data::new("f(uint256,bytes)").number(7u8).last_bytes(&bytes).end();
            let mut expected = event("f(uint256,bytes)")[..4].to_vec();
            for number in [7, 64, length as u128] {
                expected.extend(word_of(number));
            }
            expected.extend(&bytes);
            expected.resize(4 + 32 * (3 + words), 0);
            assert_eq!(data, expected, "{length} bytes");
        }
    }

    #[test]
    fn only_whole_bytes_are_read() {
        assert_eq!(bytes_in(&json!("0x")), Some(vec![]));
        assert_eq!(bytes_in(&json!("0x00fFa7")), Some(vec![0, 255, 0xa7]));
        for wrong in [
            "",
            "00",
            "0x0",
            "0x+1",
            "0x-1",
            "0x 1",
            "0xg0",
            "0x0g",
            "0x0\u{e9}",
            "0X00",
        ] {
            assert_eq!(bytes_in(&json!(wrong)), None, "{wrong}");
        }
        let word = "0x".to_owned() + &"0a".repeat(32);
        assert_eq!(words_in(&json!(word)), Some(vec![[10; 32]]));
        assert_eq!(words_in(&json!(word + "0a")), None);
    }

    #[test]
    fn only_possible_numbers_are_read() {
        assert_eq!(quantity(&json!("0x0")), Some(0));
        assert_eq!(quantity(&json!("0xaBc")), Some(0xabc));
        let largest = format!("0x{}", "f".repeat(32));
        assert_eq!(quantity(&json!(largest)), Some(u128::MAX));
        assert_eq!(
            quantity(&json!(format!("{largest}0"))),
            Some(u128::MAX),
            "more than this program knows"
        );
        assert_eq!(small_quantity(&json!("0xffffffffffffffff")), Some(u64::MAX));
        assert_eq!(small_quantity(&json!("0x10000000000000000")), None);
        for wrong in ["", "0", "0x", "0x+1", "0x-1", "0x1 ", "0xg"] {
            assert_eq!(quantity(&json!(wrong)), None, "{wrong}");
        }
        assert_eq!(quantity(&json!(5)), None);
        // In a word, a number or an address has only zeros in front.
        assert_eq!(number(&word_of(u128::MAX)), Some(u128::MAX));
        let mut word = [0; 32];
        word[15] = 1;
        assert_eq!((number(&word), address(&word).is_some()), (None, true));
        word[11] = 1;
        assert_eq!(address(&word), None);
    }
}
