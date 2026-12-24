// SPDX-License-Identifier: BSD-3-Clause
//! Proof that whoever sent a public share knows its secret.
//!
//! Without it, a dishonest buyer could pick a public share that cancels out the seller's, and spend the OMB alone.
//! The proof is a Schnorr signature whose challenge also covers the role and the deal, so it fits nothing else.

use crate::deal::{DealId, Role};
use crate::hash::{Word, hash_to_scalar, tag};
use crate::keys::{KeyError, PublicShare, SpendShare};
use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use zeroize::Zeroizing;

/// A proof of knowledge of a [`SpendShare`]: the 32 bytes of R, then the 32 bytes of z.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyProof([u8; 64]);

impl KeyProof {
    /// Proves that this side knows `share`, for one role in one deal.
    pub fn new(share: &SpendShare, role: Role, deal: DealId) -> Result<Self, KeyError> {
        let mut random = Zeroizing::new([0; 32]);
        getrandom::fill(random.as_mut_slice()).map_err(|_| KeyError::NoRandomness)?;
        let nonce = nonce(share, &random, role, deal);
        if *nonce == Scalar::ZERO {
            return Err(KeyError::NoRandomness);
        }

        let r = EdwardsPoint::mul_base(&nonce).compress().to_bytes();
        let z = *nonce + challenge(&r, &share.public(), role, deal) * share.scalar();
        let mut proof = [0; 64];
        proof[..32].copy_from_slice(&r);
        proof[32..].copy_from_slice(z.as_bytes());
        Ok(Self(proof))
    }

    /// Checks that the sender of `key` knows its secret, in this role and for this deal.
    pub fn verify(&self, key: &PublicShare, role: Role, deal: DealId) -> Result<(), KeyError> {
        let (r, z): (Word, Word) = (self.half(0), self.half(32));
        let z: Option<Scalar> = Scalar::from_canonical_bytes(z).into();
        let z = z.ok_or(KeyError::BadProof)?;
        // z*G - c*S must give back R. Comparing encodings leaves only one accepted form of R.
        let c = challenge(&r, key, role, deal);
        let expected = EdwardsPoint::vartime_double_scalar_mul_basepoint(&-c, &key.0, &z);
        if expected.is_identity() || expected.compress().to_bytes() != r {
            return Err(KeyError::BadProof);
        }
        Ok(())
    }

    /// Reads a proof that the other side sent. [`verify`](KeyProof::verify) does the checking.
    pub fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes)
    }

    /// The 64 bytes to send.
    pub fn to_bytes(&self) -> [u8; 64] {
        self.0
    }

    fn half(&self, start: usize) -> Word {
        let mut half = [0; 32];
        half.copy_from_slice(&self.0[start..start + 32]);
        half
    }
}

/// The secret number that hides the share in a proof. Two proofs with one nonce give the share away. So the nonce
/// covers the share and the purpose of the proof, too, and does not rely on the random number generator alone.
fn nonce(share: &SpendShare, random: &Word, role: Role, deal: DealId) -> Zeroizing<Scalar> {
    let words = Zeroizing::new([
        tag("Ombre Exchange v1 proof nonce"),
        *share.to_bytes(),
        *random,
        role.word(),
        deal.to_word(),
    ]);
    Zeroizing::new(hash_to_scalar(words.as_slice()))
}

fn challenge(r: &Word, key: &PublicShare, role: Role, deal: DealId) -> Scalar {
    hash_to_scalar(&[
        tag("Ombre Exchange v1 proof"),
        role.word(),
        deal.to_word(),
        key.to_bytes(),
        *r,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Deal, Network};

    #[test]
    fn a_repeated_random_number_does_not_repeat_a_nonce() {
        let deal = |omb_amount| {
            let deal = Deal {
                network: Network::Regtest,
                omb_amount,
                omb_confirmations: 10,
                chain_id: 1,
                factory: [1; 20],
                asset: [0; 20],
                asset_amount: 1,
                buyer: [2; 20],
                seller: [3; 20],
                t1_seconds: 1,
                t2_seconds: 2,
                buyer_nonce: [4; 32],
                seller_nonce: [5; 32],
            };
            deal.id().unwrap()
        };
        let [one, two] =
            [1, 2].map(|n| SpendShare::from_bytes(&core::array::from_fn(|i| [n, 0][i.min(1)])).unwrap());
        let nonces = [
            nonce(&one, &[0; 32], Role::Buyer, deal(1)),
            nonce(&two, &[0; 32], Role::Buyer, deal(1)),
            nonce(&one, &[1; 32], Role::Buyer, deal(1)),
            nonce(&one, &[0; 32], Role::Seller, deal(1)),
            nonce(&one, &[0; 32], Role::Buyer, deal(2)),
        ];
        for (i, nonce) in nonces.iter().enumerate() {
            assert!(!nonces[..i].contains(nonce), "nonce {i} came up before");
        }
    }
}
