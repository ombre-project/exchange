// SPDX-License-Identifier: BSD-3-Clause
//! Deals: every term counts, and terms that cannot work are refused.

mod common;
use common::*;
use std::collections::HashSet;
use swap_keys::*;

/// The deal with one term changed, for every term.
fn changed(deal: &Deal) -> Vec<Deal> {
    let change = |edit: fn(&mut Deal)| {
        let mut other = deal.clone();
        edit(&mut other);
        assert_ne!(&other, deal);
        other
    };
    vec![
        change(|d| d.network = Network::Mainnet),
        change(|d| d.network = Network::Testnet),
        change(|d| d.network = Network::Stagenet),
        change(|d| d.omb_amount ^= 1 << 40),
        change(|d| d.omb_confirmations += 1),
        change(|d| d.chain_id += 1),
        change(|d| d.factory[0] ^= 1),
        change(|d| d.factory[19] ^= 1),
        change(|d| d.asset[0] ^= 1),
        change(|d| d.asset[19] ^= 1),
        change(|d| d.asset_amount ^= 1 << 100),
        change(|d| d.buyer[7] ^= 1),
        change(|d| d.seller[7] ^= 1),
        change(|d| core::mem::swap(&mut d.buyer, &mut d.seller)),
        change(|d| d.t1_seconds -= 1),
        change(|d| d.t2_seconds += 1),
        change(|d| d.buyer_nonce[31] ^= 1),
        change(|d| d.seller_nonce[31] ^= 1),
        change(|d| core::mem::swap(&mut d.buyer_nonce, &mut d.seller_nonce)),
    ]
}

#[test]
fn every_term_changes_the_id() {
    let mut random = Random::new();
    for _ in 0..CASES {
        let deal = random.deal();
        let mut ids = HashSet::from([deal.id().unwrap().to_word()]);
        for other in changed(&deal) {
            assert!(
                ids.insert(other.id().unwrap().to_word()),
                "two deals with one ID: {deal:?} {other:?}"
            );
        }
        assert_eq!(deal.id(), deal.clone().id());
    }
}

#[test]
fn deals_that_cannot_work_are_refused() {
    let good = Random::new().deal();
    assert!(good.id().is_ok());
    let refused = |error: DealError, edit: fn(&mut Deal)| {
        let mut deal = good.clone();
        edit(&mut deal);
        assert_eq!(deal.id(), Err(error), "{deal:?}");
    };
    refused(DealError::Amount, |d| d.omb_amount = 0);
    refused(DealError::Amount, |d| d.asset_amount = 0);
    refused(DealError::Confirmations, |d| d.omb_confirmations = 0);
    refused(DealError::Confirmations, |d| d.omb_confirmations = 9);
    refused(DealError::Timelocks, |d| d.t1_seconds = 0);
    refused(DealError::Timelocks, |d| d.t2_seconds = d.t1_seconds);
    refused(DealError::Timelocks, |d| d.t2_seconds = d.t1_seconds - 1);
    refused(DealError::Address, |d| d.chain_id = 0);
    refused(DealError::Address, |d| d.factory = [0; 20]);
    refused(DealError::Address, |d| d.buyer = [0; 20]);
    refused(DealError::Address, |d| d.seller = [0; 20]);
    refused(DealError::Nonce, |d| d.seller_nonce = d.buyer_nonce);
}

#[test]
fn the_limits_themselves_are_accepted() {
    let mut deal = Random::new().deal();
    deal.asset = [0; 20]; // ETH
    deal.omb_confirmations = 10;
    (deal.omb_amount, deal.asset_amount) = (1, 1);
    (deal.t1_seconds, deal.t2_seconds) = (1, 2);
    assert!(deal.id().is_ok());
    (deal.omb_amount, deal.asset_amount) = (u64::MAX, u128::MAX);
    (deal.t1_seconds, deal.t2_seconds) = (u32::MAX - 1, u32::MAX);
    assert!(deal.id().is_ok());
}

#[test]
fn the_values_for_arbitrum_one_are_the_agreed_ones() {
    assert_eq!((ARBITRUM_ONE, OMB_CONFIRMATIONS), (42161, 20));
    assert_eq!((T1_SECONDS, T2_SECONDS), (108_000, 201_600));
}

#[test]
fn networks_differ_where_the_protocol_relies_on_it() {
    use Network::*;
    let names = [Mainnet, Testnet, Stagenet, Regtest].map(Network::nettype);
    assert_eq!(names, ["mainnet", "testnet", "stagenet", "fakechain"]);
    assert_eq!(Mainnet.genesis(), Regtest.genesis());
    assert_eq!(
        HashSet::from([Mainnet, Testnet, Stagenet].map(Network::genesis)).len(),
        3
    );
}
