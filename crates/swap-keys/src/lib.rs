// SPDX-License-Identifier: BSD-3-Clause
//! Keys, proofs and addresses for Ombre Exchange swaps. `docs/protocol.md` explains how a swap uses them.
//!
//! The OMB of a swap waits at an Ombre address whose keys are split between the two sides:
//!
//! 1. Both sides agree on a [`Deal`] and compute its [`DealId`].
//! 2. Each side makes a [`SpendShare`] and a [`ViewShare`], and saves both to disk before it sends anything.
//! 3. Each side sends its [`PublicShare`], a [`KeyProof`] and its view share, and checks what it gets.
//! 4. Both build the same [`JointAccount`]. The seller pays the OMB to its address.
//! 5. When one side reveals its spend share on the EVM chain, the other side can compute the spend key.
//!
//! ```
//! use swap_keys::*;
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let deal = Deal {
//!     network: Network::Regtest,
//!     omb_amount: 250_000_000_000, // 250 OMB
//!     omb_confirmations: OMB_CONFIRMATIONS,
//!     chain_id: ARBITRUM_ONE,
//!     factory: [1; 20],
//!     asset: [0; 20], // ETH
//!     asset_amount: 10_000_000_000_000_000, // 0.01 ETH
//!     buyer: [2; 20],
//!     seller: [3; 20],
//!     t1_seconds: T1_SECONDS,
//!     t2_seconds: T2_SECONDS,
//!     buyer_nonce: [4; 32],
//!     seller_nonce: [5; 32],
//! };
//! let id = deal.id()?;
//! let (buyer, seller) = (SpendShare::generate()?, SpendShare::generate()?);
//! let (buyer_view, seller_view) = (ViewShare::generate()?, ViewShare::generate()?);
//!
//! // The seller sends 32 + 64 + 32 bytes, and the buyer checks them.
//! let proof = KeyProof::new(&seller, Role::Seller, id)?;
//! let seller_public = PublicShare::from_bytes(&seller.public().to_bytes())?;
//! proof.verify(&seller_public, Role::Seller, id)?;
//!
//! let joint = JointAccount::new([&buyer.public(), &seller_public], [&buyer_view, &seller_view])?;
//! assert!(joint.address(deal.network).starts_with('2'));
//!
//! // The seller's claim publishes the seller's share. Now the buyer can spend the OMB.
//! let published = seller.to_evm_word();
//! let spend_key = joint.spend_key(&buyer, &SpendShare::from_evm_word(&published)?)?;
//! # let _ = spend_key;
//! # Ok(())
//! # }
//! ```

#[cfg(not(curve25519_dalek_backend = "serial"))]
compile_error!(
    "swap-keys needs curve25519-dalek's plain arithmetic, which .cargo/config.toml selects. \
     Build inside the repository and unset RUSTFLAGS."
);

mod address;
mod deal;
mod escrow;
mod hash;
mod joint;
mod keys;
mod network;
mod proof;
mod wallet;

pub use deal::{
    ARBITRUM_ONE, Deal, DealError, DealId, EvmAddress, OMB_CONFIRMATIONS, Role, T1_SECONDS, T2_SECONDS,
};
pub use escrow::{EscrowTerms, deployed, implementation};
pub use hash::Word;
pub use joint::JointAccount;
pub use keys::{JointSpendKey, JointViewKey, KeyError, PublicShare, SecretKey, SpendShare, ViewShare, kind};
pub use network::Network;
pub use proof::KeyProof;
pub use wallet::{account_key, backup_key};
