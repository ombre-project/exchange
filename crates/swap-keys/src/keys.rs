// SPDX-License-Identifier: BSD-3-Clause
//! Secret and public halves of the keys that a swap uses.

use crate::hash::{Word, keccak256};
use core::fmt;
use core::marker::PhantomData;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use zeroize::Zeroizing;

/// Why a key, a proof or a revealed secret was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The operating system gave no random numbers.
    NoRandomness,
    /// The secret is 0, or it is L or more.
    BadSecret,
    /// The bytes are not the one correct encoding of a usable public key.
    BadPoint,
    /// The proof does not show that its sender knows the secret of this share, in this role and deal.
    BadProof,
    /// The two sides' shares cancel each other out, or form an address that a swap must not use.
    BadPair,
    /// The two secrets do not add up to the key of the joint address.
    WrongSecret,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoRandomness => "the operating system gave no random numbers",
            Self::BadSecret => "the secret is not a number from 1 to L - 1",
            Self::BadPoint => "the public key is not valid",
            Self::BadProof => "the proof of the public key does not fit this deal",
            Self::BadPair => "the two sides' shares do not form a usable address",
            Self::WrongSecret => "the secrets do not open the joint address",
        })
    }
}

impl std::error::Error for KeyError {}

/// Names for what a [`SecretKey`] is, so that the compiler refuses one in place of another.
pub mod kind {
    /// One side's half of the spend key.
    pub enum SpendShare {}
    /// One side's half of the view key.
    pub enum ViewShare {}
    /// The whole spend key of the joint address.
    pub enum JointSpend {}
    /// The whole view key of the joint address.
    pub enum JointView {}
}

/// A secret number from 1 to L - 1. It is wiped from memory when it is dropped, and never printed.
pub struct SecretKey<Kind> {
    scalar: Zeroizing<Scalar>,
    kind: PhantomData<Kind>,
}

/// One side's half of the spend key. Claiming or refunding on the EVM chain publishes it.
pub type SpendShare = SecretKey<kind::SpendShare>;
/// One side's half of the view key. Both sides send theirs to each other, so that both can watch the OMB arrive.
pub type ViewShare = SecretKey<kind::ViewShare>;
/// The whole spend key: whoever has it can spend the OMB.
pub type JointSpendKey = SecretKey<kind::JointSpend>;
/// The whole view key: whoever has it can see the OMB.
pub type JointViewKey = SecretKey<kind::JointView>;

impl<Kind> SecretKey<Kind> {
    pub(crate) fn new(scalar: Scalar) -> Result<Self, KeyError> {
        let scalar = Zeroizing::new(scalar);
        if *scalar == Scalar::ZERO {
            return Err(KeyError::BadSecret);
        }
        Ok(Self {
            scalar,
            kind: PhantomData,
        })
    }

    pub(crate) fn scalar(&self) -> &Scalar {
        &self.scalar
    }

    pub(crate) fn point(&self) -> EdwardsPoint {
        EdwardsPoint::mul_base(&self.scalar)
    }

    /// Reads 32 little-endian bytes, the form that Ombre's wallet uses.
    pub fn from_bytes(bytes: &Word) -> Result<Self, KeyError> {
        let scalar: Option<Scalar> = Scalar::from_canonical_bytes(*bytes).into();
        Self::new(scalar.ok_or(KeyError::BadSecret)?)
    }

    /// The 32 little-endian bytes that Ombre's wallet uses.
    pub fn to_bytes(&self) -> Zeroizing<Word> {
        Zeroizing::new(self.scalar.to_bytes())
    }
}

impl SpendShare {
    /// Makes a new share. Use it for one deal only.
    pub fn generate() -> Result<Self, KeyError> {
        Self::new(random_scalar()?)
    }

    /// Reads a share from the `uint256` that the escrow contract takes, which is big-endian.
    pub fn from_evm_word(word: &Word) -> Result<Self, KeyError> {
        let mut bytes = Zeroizing::new(*word);
        bytes.reverse();
        Self::from_bytes(&bytes)
    }

    /// The share as the `uint256` that the escrow contract takes, which is big-endian.
    pub fn to_evm_word(&self) -> Zeroizing<Word> {
        let mut word = self.to_bytes();
        word.reverse();
        word
    }

    /// The public key of this share.
    pub fn public(&self) -> PublicShare {
        PublicShare(self.point())
    }
}

impl ViewShare {
    /// Makes a new share. Use it for one deal only.
    pub fn generate() -> Result<Self, KeyError> {
        Self::new(random_scalar()?)
    }
}

impl<Kind> fmt::Debug for SecretKey<Kind> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(hidden)")
    }
}

/// The public key of a [`SpendShare`]. Every value of this type passed the full check in
/// [`from_bytes`](PublicShare::from_bytes) or came from a secret.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PublicShare(pub(crate) EdwardsPoint);

impl PublicShare {
    /// Reads a public key that the other side sent. It must be a point of the curve in its one correct encoding,
    /// not the identity, and without a small-order part.
    pub fn from_bytes(bytes: &Word) -> Result<Self, KeyError> {
        CompressedEdwardsY(*bytes)
            .decompress_nist_full()
            .map(Self)
            .ok_or(KeyError::BadPoint)
    }

    /// The 32 bytes that Ombre writes this key as.
    pub fn to_bytes(&self) -> Word {
        self.0.compress().to_bytes()
    }

    /// The hash of the key that the escrow contract stores until the secret is revealed.
    pub fn commitment(&self) -> Word {
        keccak256(&[self.to_bytes()])
    }
}

impl fmt::Debug for PublicShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PublicShare(")?;
        self.to_bytes()
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))?;
        f.write_str(")")
    }
}

/// 64 random bytes modulo L, so that every value is equally likely.
fn random_scalar() -> Result<Scalar, KeyError> {
    let mut bytes = Zeroizing::new([0; 64]);
    getrandom::fill(bytes.as_mut_slice()).map_err(|_| KeyError::NoRandomness)?;
    Ok(Scalar::from_bytes_mod_order_wide(&bytes))
}
