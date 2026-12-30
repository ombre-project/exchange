// SPDX-License-Identifier: BSD-3-Clause
//! The user's accounts on the EVM chains, and transactions that they sign (EIP-1559).

use crate::abi::keccak256;
use secp256k1::ecdsa::RecoverableSignature;
use secp256k1::{Message, PublicKey, SecretKey};
use std::collections::BTreeMap;
use swap_engine::{NoAnswer, Signed};
use swap_keys::{EvmAddress, Word};
use zeroize::Zeroizing;

/// The secret keys of the user's accounts. The same account works on every EVM chain.
///
/// This keeps them only in memory. Whoever makes a new key must save it before anybody sends something to its address.
#[derive(Default)]
pub struct Accounts(BTreeMap<EvmAddress, Zeroizing<Word>>);

impl Accounts {
    /// Adds an account, and gives its address. `None` if this is no secret key.
    pub fn add(&mut self, key: Zeroizing<Word>) -> Option<EvmAddress> {
        let mut secret = SecretKey::from_secret_bytes(*key).ok()?;
        let public = PublicKey::from_secret_key(&secret).serialize_uncompressed();
        secret.non_secure_erase();
        let hash = keccak256(&public[1..]);
        let address = core::array::from_fn(|i| hash[i + 12]);
        self.0.insert(address, key);
        Some(address)
    }

    /// Signs a transaction of this account.
    pub(crate) fn sign(&self, account: &EvmAddress, tx: &Transaction) -> Result<Signed, NoAnswer> {
        let key = self
            .0
            .get(account)
            .ok_or(NoAnswer("the key of the account is missing".into()))?;
        let mut key = SecretKey::from_secret_bytes(**key).map_err(|error| NoAnswer(error.to_string()))?;
        let message = Message::from_digest(keccak256(&tx.encode(None)));
        let signature = RecoverableSignature::sign_ecdsa_recoverable(message, &key);
        key.non_secure_erase();
        let (parity, signature) = signature.serialize_compact();
        let raw = tx.encode(Some((parity.to_u8(), &signature)));
        Ok(Signed {
            hash: keccak256(&raw),
            raw,
        })
    }
}

/// A transaction of the type that EIP-1559 has introduced.
pub(crate) struct Transaction {
    pub(crate) chain_id: u64,
    pub(crate) nonce: u64,
    /// The highest price for one unit of gas on top of the price that the block has.
    pub(crate) tip: u128,
    /// The highest price for one unit of gas, together with that.
    pub(crate) max_fee: u128,
    pub(crate) gas_limit: u64,
    pub(crate) to: EvmAddress,
    /// How much ETH goes with it.
    pub(crate) value: u128,
    pub(crate) data: Vec<u8>,
}

impl Transaction {
    /// The bytes to sign, or with the signature, the bytes to send.
    fn encode(&self, signature: Option<(u8, &[u8; 64])>) -> Vec<u8> {
        let mut fields = Vec::new();
        number(&mut fields, self.chain_id.into());
        number(&mut fields, self.nonce.into());
        number(&mut fields, self.tip);
        number(&mut fields, self.max_fee);
        number(&mut fields, self.gas_limit.into());
        text(&mut fields, &self.to);
        number(&mut fields, self.value);
        text(&mut fields, &self.data);
        length(&mut fields, 0xc0, 0); // no access list
        if let Some((parity, signature)) = signature {
            number(&mut fields, parity.into());
            for half in signature.chunks(32) {
                without_zeros(&mut fields, half);
            }
        }
        let mut bytes = vec![2];
        length(&mut bytes, 0xc0, fields.len());
        bytes.extend(fields);
        bytes
    }
}

// The encoding is RLP: every text and every list begins with its length.

/// The first bytes of a text (`kind` is 0x80) or of a list (0xc0).
fn length(out: &mut Vec<u8>, kind: u8, length: usize) {
    if length < 56 {
        out.push(kind + length as u8);
    } else {
        let bytes = (length as u64).to_be_bytes();
        let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
        out.push(kind + 55 + (8 - zeros) as u8);
        out.extend_from_slice(&bytes[zeros..]);
    }
}

fn text(out: &mut Vec<u8>, bytes: &[u8]) {
    if !matches!(bytes, [byte] if *byte < 0x80) {
        length(out, 0x80, bytes.len());
    }
    out.extend_from_slice(bytes);
}

fn number(out: &mut Vec<u8>, number: u128) {
    without_zeros(out, &number.to_be_bytes());
}

/// A number, without the zeros in front.
fn without_zeros(out: &mut Vec<u8>, bytes: &[u8]) {
    let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
    text(out, &bytes[zeros..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_those_of_rlp() {
        let encoded = |bytes: &[u8]| {
            let mut out = Vec::new();
            text(&mut out, bytes);
            assert!(out.ends_with(bytes));
            out.truncate(out.len() - bytes.len());
            out
        };
        assert_eq!(encoded(&[]), [0x80]);
        assert_eq!(encoded(&[0x7f]), [0; 0], "one small byte stands for itself");
        assert_eq!(encoded(&[0x80]), [0x81]);
        assert_eq!(encoded(&[1; 55]), [0xb7]);
        assert_eq!(encoded(&[1; 56]), [0xb8, 56]);
        assert_eq!(encoded(&[1; 255]), [0xb8, 255]);
        assert_eq!(encoded(&[1; 256]), [0xb9, 1, 0]);
        assert_eq!(encoded(&[1; 65_536]), [0xba, 1, 0, 0]);
        let list = |size| {
            let mut out = Vec::new();
            length(&mut out, 0xc0, size);
            out
        };
        assert_eq!(
            (list(0), list(55), list(56)),
            (vec![0xc0], vec![0xf7], vec![0xf8, 56])
        );
        // A number has no zeros in front, and zero is an empty text.
        for (value, expected) in [
            (0, vec![0x80]),
            (1, vec![1]),
            (128, vec![0x81, 128]),
            (256, vec![0x82, 1, 0]),
        ] {
            let mut out = Vec::new();
            number(&mut out, value);
            assert_eq!(out, expected);
        }
    }
}
