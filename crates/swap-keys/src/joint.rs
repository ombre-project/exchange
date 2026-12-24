// SPDX-License-Identifier: BSD-3-Clause
//! The Ombre address that holds the OMB during a swap. Its keys are the sums of the two sides' shares.

use crate::address;
use crate::keys::{JointSpendKey, JointViewKey, KeyError, PublicShare, SpendShare, ViewShare};
use crate::network::Network;
use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::traits::IsIdentity;

/// The address of one swap and the key to watch it. Neither side can spend from it alone.
#[derive(Debug)]
pub struct JointAccount {
    spend: EdwardsPoint,
    view: JointViewKey,
}

impl JointAccount {
    /// Adds up both sides' shares. Check the other side's [`KeyProof`](crate::KeyProof) first.
    pub fn new(spend_shares: [&PublicShare; 2], view_shares: [&ViewShare; 2]) -> Result<Self, KeyError> {
        let spend = spend_shares[0].0 + spend_shares[1].0;
        let view = JointViewKey::new(view_shares[0].scalar() + view_shares[1].scalar());
        let view = view.map_err(|_| KeyError::BadPair)?;
        // Equal keys would make an address in the style of legacy Ombre wallets, which swaps never use.
        if spend.is_identity() || spend == view.point() {
            return Err(KeyError::BadPair);
        }
        Ok(Self { spend, view })
    }

    /// The standard Ombre address that the seller pays.
    pub fn address(&self, network: Network) -> String {
        address::encode(
            network,
            &self.spend.compress().to_bytes(),
            &self.view.point().compress().to_bytes(),
        )
    }

    /// The key to watch the address with.
    pub fn view_key(&self) -> &JointViewKey {
        &self.view
    }

    /// The key to spend the OMB with, from this side's own share and the one that the other side revealed.
    pub fn spend_key(&self, own: &SpendShare, revealed: &SpendShare) -> Result<JointSpendKey, KeyError> {
        let key = JointSpendKey::new(own.scalar() + revealed.scalar()).map_err(|_| KeyError::WrongSecret)?;
        if key.point() != self.spend {
            return Err(KeyError::WrongSecret);
        }
        Ok(key)
    }
}
