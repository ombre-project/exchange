// SPDX-License-Identifier: BSD-3-Clause
//! Secrets and public keys: what is accepted, what is refused, and what is never shown.

mod common;
use common::*;
use curve25519_dalek::constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION};
use curve25519_dalek::edwards::CompressedEdwardsY;
use swap_keys::*;

#[test]
fn a_secret_must_be_from_1_to_l_minus_1() {
    let one = core::array::from_fn(|i| u8::from(i == 0));
    let mut largest = L;
    largest[0] -= 1;
    for good in [one, largest] {
        assert_eq!(*SpendShare::from_bytes(&good).unwrap().to_bytes(), good);
        assert_eq!(*ViewShare::from_bytes(&good).unwrap().to_bytes(), good);
    }
    for bad in [[0; 32], L, add(&L, &one), add(&L, &L), [0xff; 32]] {
        assert_eq!(SpendShare::from_bytes(&bad).unwrap_err(), KeyError::BadSecret);
        assert_eq!(ViewShare::from_bytes(&bad).unwrap_err(), KeyError::BadSecret);
        assert_eq!(JointSpendKey::from_bytes(&bad).unwrap_err(), KeyError::BadSecret);
        assert_eq!(JointViewKey::from_bytes(&bad).unwrap_err(), KeyError::BadSecret);
    }
}

#[test]
fn a_secret_has_one_form_only() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let share = random.spend_share();
        let bytes = *share.to_bytes();
        // The same number plus L, 2L, ... gives the same public key, so all of them must be refused.
        let mut other = bytes;
        for _ in 0..14 {
            other = add(&other, &L);
            assert_eq!(SpendShare::from_bytes(&other).unwrap_err(), KeyError::BadSecret);
        }
    }
}

#[test]
fn the_evm_word_is_the_same_number_in_the_other_byte_order() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let share = random.spend_share();
        let word = *share.to_evm_word();
        let reversed: Word = core::array::from_fn(|i| word[31 - i]);
        assert_eq!(reversed, *share.to_bytes());
        assert_eq!(
            *SpendShare::from_evm_word(&word).unwrap().to_bytes(),
            *share.to_bytes()
        );
    }
    let two = SpendShare::from_evm_word(&core::array::from_fn(|i| if i == 31 { 2 } else { 0 })).unwrap();
    assert_eq!(
        two.public().to_bytes(),
        (ED25519_BASEPOINT_POINT + ED25519_BASEPOINT_POINT).compress().0
    );
}

#[test]
fn new_shares_are_different_and_in_range() {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..CASES {
        for bytes in [
            *SpendShare::generate().unwrap().to_bytes(),
            *ViewShare::generate().unwrap().to_bytes(),
        ] {
            assert!(SpendShare::from_bytes(&bytes).is_ok());
            assert!(seen.insert(bytes), "the same share twice");
        }
    }
    // The top four bits of a number below L are 0 and the next ones vary, so the whole range is in use.
    assert!(seen.iter().any(|bytes| bytes[31] == 0x0f) && seen.iter().any(|bytes| bytes[31] == 0));
}

#[test]
fn a_public_key_survives_the_round_trip() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let public = random.spend_share().public();
        assert_eq!(PublicShare::from_bytes(&public.to_bytes()), Ok(public));
    }
}

#[test]
fn small_order_parts_are_refused() {
    let mut random = Random::new();
    for small in EIGHT_TORSION {
        assert_eq!(
            PublicShare::from_bytes(&small.compress().0),
            Err(KeyError::BadPoint)
        );
    }
    for _ in 0..CASES {
        let good = CompressedEdwardsY(random.spend_share().public().to_bytes())
            .decompress()
            .unwrap();
        for small in &EIGHT_TORSION[1..] {
            let mixed = (good + small).compress();
            assert!(
                mixed.decompress().is_some(),
                "the curve library alone accepts this point"
            );
            assert_eq!(PublicShare::from_bytes(&mixed.0), Err(KeyError::BadPoint));
        }
    }
}

#[test]
fn random_bytes_are_accepted_only_as_the_exact_encoding_of_a_group_member() {
    let mut random = Random::new();
    let mut accepted = 0;
    for _ in 0..4000 {
        let bytes = random.word();
        if let Ok(public) = PublicShare::from_bytes(&bytes) {
            assert_eq!(public.to_bytes(), bytes);
            assert!(CompressedEdwardsY(bytes).decompress().unwrap().is_torsion_free());
            accepted += 1;
        }
    }
    // Half of all numbers are on the curve, and one curve point in eight is in the group: about 250 of 4000.
    assert!((150..=350).contains(&accepted), "{accepted} of 4000 accepted");
}

#[test]
fn secrets_are_never_printed() {
    let mut random = Random::new();
    let (spend, view) = (random.spend_share(), random.view_share());
    let joint = JointAccount::new(
        [&spend.public(), &random.spend_share().public()],
        [&view, &random.view_share()],
    );
    let printed = format!("{spend:?} {view:?} {:?}", joint.unwrap());
    assert_eq!(printed.matches("SecretKey(hidden)").count(), 3, "{printed}");
    for secret in [&*spend.to_bytes(), &*view.to_bytes(), &*spend.to_evm_word()] {
        assert!(!printed.contains(&to_hex(secret)));
    }
    assert_eq!(
        format!("{:?}", spend.public()),
        format!("PublicShare({})", to_hex(&spend.public().to_bytes()))
    );
}

#[test]
fn every_error_has_its_own_message() {
    let messages = std::collections::HashSet::from([
        KeyError::NoRandomness.to_string(),
        KeyError::BadSecret.to_string(),
        KeyError::BadPoint.to_string(),
        KeyError::BadProof.to_string(),
        KeyError::BadPair.to_string(),
        KeyError::WrongSecret.to_string(),
        DealError::Amount.to_string(),
        DealError::Confirmations.to_string(),
        DealError::Timelocks.to_string(),
        DealError::Address.to_string(),
        DealError::Nonce.to_string(),
    ]);
    assert_eq!(messages.len(), 11);
    assert!(!messages.contains(""));
}
