// SPDX-License-Identifier: BSD-3-Clause
//! The joint address: only both shares together open it, and dishonest shares do not work.

mod common;
use common::*;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use swap_keys::*;

#[test]
fn both_sides_get_the_same_address_and_the_revealed_share_opens_it() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let (buyer, seller) = (random.spend_share(), random.spend_share());
        let (buyer_view, seller_view) = (random.view_share(), random.view_share());
        let publics = (buyer.public(), seller.public());
        let of_buyer = JointAccount::new([&publics.0, &publics.1], [&buyer_view, &seller_view]).unwrap();
        let of_seller = JointAccount::new([&publics.1, &publics.0], [&seller_view, &buyer_view]).unwrap();
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Stagenet,
            Network::Regtest,
        ] {
            assert_eq!(of_buyer.address(network), of_seller.address(network));
        }
        assert_eq!(*of_buyer.view_key().to_bytes(), *of_seller.view_key().to_bytes());

        // After a claim the buyer knows the seller's share, after a refund the seller knows the buyer's.
        let claimed = of_buyer.spend_key(&buyer, &SpendShare::from_evm_word(&seller.to_evm_word()).unwrap());
        let refunded =
            of_seller.spend_key(&seller, &SpendShare::from_evm_word(&buyer.to_evm_word()).unwrap());
        assert_eq!(*claimed.unwrap().to_bytes(), *refunded.unwrap().to_bytes());
    }
}

#[test]
fn a_wrong_secret_does_not_open_the_address() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let (buyer, seller, other) = (random.spend_share(), random.spend_share(), random.spend_share());
        let views = [&random.view_share(), &random.view_share()];
        let joint = JointAccount::new([&buyer.public(), &seller.public()], views).unwrap();
        assert_eq!(
            joint.spend_key(&buyer, &other).unwrap_err(),
            KeyError::WrongSecret
        );
        assert_eq!(
            joint.spend_key(&buyer, &buyer).unwrap_err(),
            KeyError::WrongSecret
        );
        assert_eq!(
            joint.spend_key(&other, &seller).unwrap_err(),
            KeyError::WrongSecret
        );
        let minus_buyer = -Scalar::from_canonical_bytes(*buyer.to_bytes()).unwrap();
        let minus_buyer = SpendShare::from_bytes(&minus_buyer.to_bytes()).unwrap();
        assert_eq!(
            joint.spend_key(&buyer, &minus_buyer).unwrap_err(),
            KeyError::WrongSecret
        );
    }
}

#[test]
fn a_share_that_cancels_the_other_one_has_no_proof() {
    let mut random = Random::new();
    for _ in 0..CASES {
        // The attack that the proofs stop: the buyer picks x and sends x*G minus the seller's public share. Then x
        // alone is the joint spend key, and the buyer could take the OMB without paying.
        let (seller, x, deal) = (random.spend_share(), random.scalar(), random.deal().id().unwrap());
        let seller_point = CompressedEdwardsY(seller.public().to_bytes())
            .decompress()
            .unwrap();
        let rogue = EdwardsPoint::mul_base(&x) - seller_point;
        let rogue = PublicShare::from_bytes(&rogue.compress().0).unwrap();
        let views = [&random.view_share(), &random.view_share()];
        let joint = JointAccount::new([&rogue, &seller.public()], views).unwrap();
        let [one, rest] =
            [Scalar::ONE, x - Scalar::ONE].map(|n| SpendShare::from_bytes(&n.to_bytes()).unwrap());
        assert_eq!(*joint.spend_key(&one, &rest).unwrap().to_bytes(), x.to_bytes());
        let x = SpendShare::from_bytes(&x.to_bytes()).unwrap();
        // The buyer can prove x and cannot prove the share itself. The seller's own proof does not help either.
        for proof in [
            KeyProof::new(&x, Role::Buyer, deal),
            KeyProof::new(&seller, Role::Seller, deal),
        ] {
            assert_eq!(
                proof.unwrap().verify(&rogue, Role::Buyer, deal),
                Err(KeyError::BadProof)
            );
        }
    }
}

#[test]
fn a_copied_share_and_proof_are_refused() {
    let mut random = Random::new();
    let (seller, deal) = (random.spend_share(), random.deal().id().unwrap());
    let proof = KeyProof::new(&seller, Role::Seller, deal).unwrap();
    assert_eq!(
        proof.verify(&seller.public(), Role::Buyer, deal),
        Err(KeyError::BadProof)
    );
}

#[test]
fn pairs_that_make_no_usable_address_are_refused() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let (scalar, view_scalar) = (random.scalar(), random.scalar());
        let spend = |n: Scalar| SpendShare::from_bytes(&n.to_bytes()).unwrap().public();
        let view = |n: Scalar| ViewShare::from_bytes(&n.to_bytes()).unwrap();
        let (a, b) = (random.scalar(), random.scalar());

        let cancelled = JointAccount::new([&spend(scalar), &spend(-scalar)], [&view(a), &view(b)]);
        assert_eq!(cancelled.unwrap_err(), KeyError::BadPair);
        let no_view = JointAccount::new([&spend(a), &spend(b)], [&view(view_scalar), &view(-view_scalar)]);
        assert_eq!(no_view.unwrap_err(), KeyError::BadPair);
        // Spend key equal to view key: the style of legacy Ombre wallets.
        let legacy = JointAccount::new([&spend(a), &spend(b)], [&view(scalar), &view(a + b - scalar)]);
        assert_eq!(legacy.unwrap_err(), KeyError::BadPair);
    }
}
