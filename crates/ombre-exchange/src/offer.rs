// SPDX-License-Identifier: BSD-3-Clause
//! Offers: what somebody wants to buy or sell, at which price, and how much.
//!
//! Whoever makes offers sends them to everybody who connects, before anything else. The other side chooses one of them
//! and an amount, and both programs compute the same payment from that.

use crate::text::{read_amount, read_omb, show_address, show_amount, show_omb};
use swap_engine::{ChainProfile, Trade};
use swap_keys::{EvmAddress, Role};

/// A price has this many digits after the decimal point.
const PRICE_DECIMALS: u8 = 18;
/// The version of the bytes below.
const VERSION: u8 = 1;
/// How many bytes one offer takes, and how many offers one list may have.
const SIZE: usize = 57;
const MOST: usize = 100;

/// One offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    /// What the one who makes the offer does: buy or sell OMB.
    pub maker: Role,
    /// What the OMB are paid with.
    pub asset: EvmAddress,
    /// The price of one OMB, in units of 10^-18 of the asset.
    pub price: u128,
    /// The smallest and the largest amount of OMB.
    pub least: u64,
    pub most: u64,
    /// How many blocks must follow the one with the OMB payment.
    pub confirmations: u32,
}

/// The other side of a swap.
pub fn other(role: Role) -> Role {
    match role {
        Role::Buyer => Role::Seller,
        Role::Seller => Role::Buyer,
    }
}

impl Offer {
    /// Reads an offer like `sell 1 to 100 OMB at 0.05 USDC` or `buy 5 to 20 OMB at 0.0001 ETH with 60 confirmations`.
    pub fn read(text: &str, profile: &ChainProfile) -> Result<Self, String> {
        const FORM: &str = "an offer looks like this: sell 1 to 100 OMB at 0.05 USDC";
        let words: Vec<&str> = text.split_whitespace().collect();
        let (words, confirmations) = match words[..] {
            [.., "with", count, "confirmations"] => {
                let count = count
                    .parse()
                    .map_err(|_| format!("{count} is no number of confirmations"))?;
                (&words[..words.len() - 3], count)
            }
            _ => (&words[..], profile.times[0].confirmations),
        };
        let [what, least, "to", most, "OMB", "at", price, name] = *words else {
            return Err(FORM.into());
        };
        let maker = match what {
            "buy" => Role::Buyer,
            "sell" => Role::Seller,
            _ => return Err(FORM.into()),
        };
        let amount = |text| read_omb(text).ok_or(format!("{text} is no amount of OMB"));
        let asset = profile.assets.iter().find(|asset| asset.name == name);
        let asset = asset.ok_or(format!("{name} is unknown on {}", profile.name))?;
        let offer = Self {
            maker,
            asset: asset.address,
            price: read_amount(price, PRICE_DECIMALS).ok_or(format!("{price} is no price"))?,
            least: amount(least)?,
            most: amount(most)?,
            confirmations,
        };
        offer.check(profile)?;
        Ok(offer)
    }

    /// Makes sure that every amount within the limits gives a swap that this program can do.
    fn check(&self, profile: &ChainProfile) -> Result<(), String> {
        if self.least > self.most {
            return Err("the smallest amount is larger than the largest one".into());
        }
        if self.least < profile.least_omb {
            return Err(format!("a swap needs at least {}", show_omb(profile.least_omb)));
        }
        if profile.times(self.confirmations).is_none() {
            let known: Vec<_> = profile
                .times
                .iter()
                .map(|times| times.confirmations.to_string())
                .collect();
            return Err(format!("the number of confirmations can be {}", known.join(", ")));
        }
        if self.price == 0 {
            return Err("the price must be more than 0".into());
        }
        let largest = self.payment(self.most, profile);
        largest.map(drop).ok_or("nobody can pay so much".into())
    }

    /// What this much OMB costs, in the smallest unit of the asset. The last unit is rounded up. `None` if the program
    /// does not know the asset, or if the number is too large.
    fn payment(&self, omb: u64, profile: &ChainProfile) -> Option<u128> {
        let decimals = u32::from(profile.asset(&self.asset)?.decimals);
        // One OMB has 10^9 units, and the price has more digits than the asset.
        let divisor = 10u128.checked_pow(9 + u32::from(PRICE_DECIMALS).checked_sub(decimals)?)?;
        Some(u128::from(omb).checked_mul(self.price)?.div_ceil(divisor))
    }

    /// The trade for this much OMB, if the offer allows it.
    pub fn trade(&self, omb: u64, profile: &ChainProfile) -> Option<Trade> {
        let trade = Trade {
            omb_amount: omb,
            asset: self.asset,
            asset_amount: self.payment(omb, profile)?,
            confirmations: self.confirmations,
        };
        (self.least..=self.most).contains(&omb).then_some(trade)
    }

    /// Whether somebody who takes the side `role` gets exactly this trade with this offer.
    pub fn allows(&self, role: Role, trade: &Trade, profile: &ChainProfile) -> bool {
        role == other(self.maker) && self.trade(trade.omb_amount, profile).as_ref() == Some(trade)
    }

    /// Writes the offer as [`Offer::read`] reads it.
    pub fn show(&self, profile: &ChainProfile) -> String {
        let what = match self.maker {
            Role::Buyer => "buy",
            Role::Seller => "sell",
        };
        let amount = |omb: u64| show_amount(omb.into(), crate::text::OMB_DECIMALS);
        let name = profile.asset(&self.asset).map(|asset| asset.name.to_owned());
        let mut text = format!(
            "{what} {} to {} OMB at {} {}",
            amount(self.least),
            amount(self.most),
            show_amount(self.price, PRICE_DECIMALS),
            name.unwrap_or(show_address(&self.asset))
        );
        if self.confirmations != profile.times[0].confirmations {
            text += &format!(" with {} confirmations", self.confirmations);
        }
        text
    }
}

/// The offers as bytes, for everybody who connects. The number of the chain is in front, because nobody can swap from
/// one chain to another.
pub fn encode(offers: &[Offer], profile: &ChainProfile) -> Vec<u8> {
    let mut bytes = vec![VERSION];
    bytes.extend(profile.chain_id.to_be_bytes());
    for offer in offers.iter().take(MOST) {
        bytes.push(if offer.maker == Role::Buyer { 1 } else { 2 });
        bytes.extend(offer.asset);
        bytes.extend(offer.price.to_be_bytes());
        bytes.extend(offer.least.to_be_bytes());
        bytes.extend(offer.most.to_be_bytes());
        bytes.extend(offer.confirmations.to_be_bytes());
    }
    bytes
}

/// Reads the offers of somebody else.
pub fn decode(bytes: &[u8], profile: &ChainProfile) -> Result<Vec<Offer>, &'static str> {
    const BAD: &str = "the other program sends something else than offers";
    let (head, offers) = bytes.split_first_chunk::<9>().ok_or(BAD)?;
    let (version, chain) = (head[0], &head[1..]);
    if version != VERSION {
        return Err("the other program has another version");
    }
    if chain != profile.chain_id.to_be_bytes() {
        return Err("the other program uses another chain");
    }
    if offers.len() % SIZE != 0 || offers.len() > SIZE * MOST {
        return Err(BAD);
    }
    let read = |bytes: &[u8]| {
        let (role, bytes) = bytes.split_first()?;
        let (asset, bytes) = bytes.split_first_chunk()?;
        let (price, bytes) = bytes.split_first_chunk()?;
        let (least, bytes) = bytes.split_first_chunk()?;
        let (most, bytes) = bytes.split_first_chunk()?;
        let (confirmations, _) = bytes.split_first_chunk()?;
        Some(Offer {
            maker: match role {
                1 => Role::Buyer,
                2 => Role::Seller,
                _ => return None,
            },
            asset: *asset,
            price: u128::from_be_bytes(*price),
            least: u64::from_be_bytes(*least),
            most: u64::from_be_bytes(*most),
            confirmations: u32::from_be_bytes(*confirmations),
        })
    };
    offers.chunks(SIZE).map(read).collect::<Option<_>>().ok_or(BAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: ChainProfile = ChainProfile::ARBITRUM_SEPOLIA;
    const OMB: u64 = 1_000_000_000;

    fn read(text: &str) -> Offer {
        Offer::read(text, &PROFILE).unwrap()
    }

    #[test]
    fn offers_are_read_as_they_are_written() {
        for text in [
            "sell 1 to 100 OMB at 0.05 USDC",
            "buy 0.1 to 0.1 OMB at 0.000000000000000001 tUSDT",
            "sell 2.5 to 1000000 OMB at 0.00001 ETH with 60 confirmations",
        ] {
            let offer = read(text);
            assert_eq!(offer.show(&PROFILE), text);
            assert_eq!(
                decode(&encode(&[offer; 2], &PROFILE), &PROFILE),
                Ok(vec![offer; 2])
            );
        }
        assert_eq!(
            read("  sell 1  to 2 OMB at 1.50 USDC with 20 confirmations "),
            read("sell 1 to 2 OMB at 1.5 USDC")
        );
        for (wrong, why) in [
            ("", "looks like this"),
            ("sell", "looks like this"),
            ("give 1 to 2 OMB at 1 USDC", "looks like this"),
            ("sell 1 to 2 USDC at 1 OMB", "looks like this"),
            ("sell 1 to 2 OMB at 1 USDC now", "looks like this"),
            (
                "sell 1 to 2 OMB at 1 USDC with 1 confirmations",
                "can be 20, 60, 120",
            ),
            ("sell 1 to 2 OMB at 1 USDC with x confirmations", "x is no number"),
            ("sell x to 2 OMB at 1 USDC", "x is no amount"),
            ("sell 1 to -2 OMB at 1 USDC", "-2 is no amount"),
            ("sell 3 to 2 OMB at 1 USDC", "larger than the largest"),
            ("sell 0.09 to 2 OMB at 1 USDC", "at least 0.1 OMB"),
            ("sell 1 to 2 OMB at 0 USDC", "more than 0"),
            ("sell 1 to 2 OMB at 1,5 USDC", "1,5 is no price"),
            ("sell 1 to 2 OMB at 1 DAI", "DAI is unknown on Arbitrum Sepolia"),
            ("sell 1 to 2 OMB at 1 usdc", "usdc is unknown"),
            (
                "sell 1 to 18000000000 OMB at 100000000000 ETH",
                "nobody can pay so much",
            ),
        ] {
            let error = Offer::read(wrong, &PROFILE).unwrap_err();
            assert!(error.contains(why), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_payment_is_exact_and_rounded_up() {
        let pays = |text: &str, omb: u64| read(text).trade(omb, &PROFILE).map(|trade| trade.asset_amount);
        // USDC has 6 digits, ETH has 18.
        assert_eq!(pays("sell 1 to 100 OMB at 0.05 USDC", 25 * OMB), Some(1_250_000));
        assert_eq!(
            pays("sell 1 to 100 OMB at 0.05 USDC", 25 * OMB + 1),
            Some(1_250_001)
        );
        assert_eq!(pays("sell 1 to 100 OMB at 0.0000001 USDC", OMB), Some(1));
        assert_eq!(
            pays("buy 1 to 100 OMB at 0.00001 ETH", 3 * OMB),
            Some(30_000_000_000_000)
        );
        assert_eq!(
            pays("buy 1 to 100 OMB at 0.000000000000000001 ETH", OMB + 1),
            Some(2)
        );
        let all = "buy 1 to 18000000000 OMB at 1 ETH";
        assert_eq!(
            pays(all, 18_000_000_000 * OMB),
            Some(18_000_000_000 * 10u128.pow(18))
        );
        // Both limits are possible, and nothing beyond them.
        let offer = "sell 1 to 100 OMB at 1 USDC";
        assert!(pays(offer, OMB).is_some() && pays(offer, 100 * OMB).is_some());
        assert_eq!((pays(offer, OMB - 1), pays(offer, 100 * OMB + 1)), (None, None));
    }

    #[test]
    fn only_the_same_trade_is_allowed() {
        let offer = read("sell 1 to 100 OMB at 0.05 USDC");
        let trade = offer.trade(2 * OMB, &PROFILE).unwrap();
        assert!(offer.allows(Role::Buyer, &trade, &PROFILE));
        assert!(!offer.allows(Role::Seller, &trade, &PROFILE));
        let changes: [fn(&mut Trade); 5] = [
            |trade| trade.omb_amount += 1,
            |trade| trade.asset_amount -= 1,
            |trade| trade.asset_amount += 1,
            |trade| trade.asset = [0; 20],
            |trade| trade.confirmations = 60,
        ];
        for change in changes {
            let mut other = trade.clone();
            change(&mut other);
            assert!(!offer.allows(Role::Buyer, &other, &PROFILE), "{other:?}");
        }
    }

    #[test]
    fn strange_offers_do_no_harm() {
        let good = encode(&[read("sell 1 to 100 OMB at 0.05 USDC")], &PROFILE);
        assert_eq!(good.len(), 9 + SIZE);
        assert_eq!(decode(&good[..9], &PROFILE), Ok(vec![]));
        let other = ChainProfile::PRIVATE;
        assert_eq!(decode(&good, &other), Err("the other program uses another chain"));
        for (place, value) in [(0, 2), (9, 0), (9, 3)] {
            let mut bad = good.clone();
            bad[place] = value;
            assert!(decode(&bad, &PROFILE).is_err(), "{place}");
        }
        for length in [0, 8, 10, 65] {
            assert!(decode(&good[..length], &PROFILE).is_err(), "{length}");
        }
        let many = vec![read("sell 1 to 100 OMB at 0.05 USDC"); 101];
        assert_eq!(decode(&encode(&many, &PROFILE), &PROFILE).unwrap().len(), 100);
        let more = [&encode(&many, &PROFILE)[..], &good[9..]].concat();
        assert!(decode(&more, &PROFILE).is_err());
        // An asset that this program does not know, and numbers without any sense
        let offer = Offer {
            maker: Role::Buyer,
            asset: [0xab; 20],
            price: u128::MAX,
            least: u64::MAX,
            most: 0,
            confirmations: u32::MAX,
        };
        assert_eq!(offer.trade(OMB, &PROFILE), None);
        assert!(
            offer
                .show(&PROFILE)
                .contains("0xABaBaBaBABabABabAbAbABAbABabababaBaBABaB")
        );
        let known = Offer {
            asset: [0; 20],
            ..offer
        };
        assert_eq!(known.trade(u64::MAX, &PROFILE), None);
    }
}
