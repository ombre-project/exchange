// SPDX-License-Identifier: BSD-3-Clause
//! Proofs of the public shares: a proof fits one key, one role and one deal, in one form only.

mod common;
use common::*;
use swap_keys::*;

const ROLES: [Role; 2] = [Role::Buyer, Role::Seller];

#[test]
fn a_proof_is_accepted_for_its_own_key_role_and_deal() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let (share, deal) = (random.spend_share(), random.deal().id().unwrap());
        for role in ROLES {
            let proof = KeyProof::new(&share, role, deal).unwrap();
            assert_eq!(proof.verify(&share.public(), role, deal), Ok(()));
            assert_eq!(KeyProof::from_bytes(proof.to_bytes()), proof);
        }
    }
}

#[test]
fn a_proof_is_refused_for_anything_else() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let share = random.spend_share();
        let (terms, other) = (random.deal(), random.spend_share());
        let deal = terms.id().unwrap();
        for (role, other_role) in [(ROLES[0], ROLES[1]), (ROLES[1], ROLES[0])] {
            let proof = KeyProof::new(&share, role, deal).unwrap();
            assert_eq!(
                proof.verify(&share.public(), other_role, deal),
                Err(KeyError::BadProof)
            );
            assert_eq!(proof.verify(&other.public(), role, deal), Err(KeyError::BadProof));
            let mut changed = terms.clone();
            changed.omb_amount ^= 2;
            assert_eq!(
                proof.verify(&share.public(), role, changed.id().unwrap()),
                Err(KeyError::BadProof)
            );
        }
    }
}

#[test]
fn every_changed_bit_breaks_a_proof() {
    let mut random = Random::new();
    let (share, deal) = (random.spend_share(), random.deal().id().unwrap());
    let proof = KeyProof::new(&share, Role::Buyer, deal).unwrap().to_bytes();
    for bit in 0..512 {
        let mut changed = proof;
        changed[bit / 8] ^= 1 << (bit % 8);
        let result = KeyProof::from_bytes(changed).verify(&share.public(), Role::Buyer, deal);
        assert_eq!(result, Err(KeyError::BadProof), "bit {bit}");
    }
}

#[test]
fn the_same_proof_cannot_be_written_in_another_way() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let (share, deal) = (random.spend_share(), random.deal().id().unwrap());
        let mut proof = KeyProof::new(&share, Role::Seller, deal).unwrap().to_bytes();
        // z + L is the same number modulo L.
        let z = add(&proof[32..].try_into().unwrap(), &L);
        proof[32..].copy_from_slice(&z);
        let result = KeyProof::from_bytes(proof).verify(&share.public(), Role::Seller, deal);
        assert_eq!(result, Err(KeyError::BadProof));
    }
}

#[test]
fn proofs_of_one_share_use_different_nonces() {
    let mut random = Random::new();
    let (share, deal) = (random.spend_share(), random.deal().id().unwrap());
    let mut seen = std::collections::HashSet::new();
    for role in ROLES {
        for _ in 0..CASES {
            let proof = KeyProof::new(&share, role, deal).unwrap().to_bytes();
            assert!(
                seen.insert(proof[..32].to_vec()),
                "two proofs with one nonce give the secret away"
            );
        }
    }
}
