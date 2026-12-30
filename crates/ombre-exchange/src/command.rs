// SPDX-License-Identifier: BSD-3-Clause
//! The commands of the user.

use crate::peer::Address;
use crate::settings::MOST_SWAPS;
use crate::text::{read_address, read_amount, read_omb};
use swap_engine::{Asset, ChainProfile, SwapId};
use swap_keys::EvmAddress;

pub const HELP: &str = "\
status                  your wallet, your accounts, and what is going on
offers ADDRESS          asks somebody for their offers
take N AMOUNT           takes offer N of the last list, for this much OMB
swaps                   everything that you have done, from the oldest to the newest
swap N                  everything about one swap
cancel N                ends a swap, as long as you have paid nothing
payout N to ADDRESS     sends the payment of a swap to another address, because your account cannot receive it
give-up N               ends a swap whose payment stays in the escrow, because the issuer of the token has frozen it
resume N                takes up again what you have given up
withdraw AMOUNT ASSET from N to ADDRESS
                        sends something away from account N. The amount can be `all`
withdraw AMOUNT ETH from ethereum to ADDRESS
                        the same for the ETH that account 1 has on Ethereum itself
withdraw AMOUNT OMB to ADDRESS
                        sends OMB away from your wallet
keys                    shows the 25 words, and the secret keys of your accounts
deploy                  puts the contracts on the test network, if nobody has done that yet
mint AMOUNT for N       makes some tUSDT for account N, which is worth nothing
exit                    ends the program. What is not finished goes on when you start it again";

/// Where something goes away from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    /// The account with this number, on the chain of the swaps.
    Account(u32),
    /// Account 1, on Ethereum.
    Ethereum,
}

/// Something that the user wants. An amount is `None` for everything that is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Status,
    Offers(Address),
    Take {
        offer: usize,
        omb: u64,
    },
    Swaps,
    Swap(SwapId),
    Cancel(SwapId),
    Payout(SwapId, EvmAddress),
    GiveUp(SwapId),
    Resume(SwapId),
    Withdraw {
        amount: Option<u128>,
        asset: Asset,
        from: From,
        to: EvmAddress,
    },
    WithdrawOmb {
        amount: Option<u64>,
        to: String,
    },
    Keys,
    Deploy,
    Mint {
        amount: u128,
        account: u32,
    },
    Exit,
}

impl Command {
    /// Reads a line. `None`: it is empty.
    pub fn read(line: &str, profile: &ChainProfile) -> Result<Option<Self>, String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let swap = |text: &str| {
            let number = text.parse().map(SwapId);
            number.map_err(|_| format!("{text} is no number of a swap"))
        };
        let account = |text: &str| {
            let number = text
                .parse()
                .ok()
                .filter(|number| (1..=MOST_SWAPS).contains(number));
            number.ok_or(format!(
                "{text} is no number of an account: that is a number from 1 to {MOST_SWAPS}"
            ))
        };
        let amount = |text: &str, asset: &Asset| {
            let amount = read_amount(text, asset.decimals).filter(|amount| *amount > 0);
            amount.ok_or(format!("{text} is no amount of {}", asset.name))
        };
        let omb = |text: &str| {
            let amount = read_omb(text).filter(|amount| *amount > 0);
            amount.ok_or(format!("{text} is no amount of OMB"))
        };
        Ok(Some(match words[..] {
            [] => return Ok(None),
            ["help"] => Self::Help,
            ["status"] => Self::Status,
            ["offers", address] => Self::Offers(Address::read(address)?),
            ["take", offer, amount] | ["take", offer, amount, "OMB"] => Self::Take {
                offer: offer
                    .parse()
                    .map_err(|_| format!("{offer} is no number of an offer"))?,
                omb: omb(amount)?,
            },
            ["swaps"] => Self::Swaps,
            ["swap", id] => Self::Swap(swap(id)?),
            ["cancel", id] => Self::Cancel(swap(id)?),
            ["payout", id, "to", to] => Self::Payout(swap(id)?, read_address(to)?),
            ["give-up", id] => Self::GiveUp(swap(id)?),
            ["resume", id] => Self::Resume(swap(id)?),
            ["withdraw", amount, "OMB", "to", to] => Self::WithdrawOmb {
                amount: if amount == "all" { None } else { Some(omb(amount)?) },
                to: to.into(),
            },
            ["withdraw", wanted, name, "from", from, "to", to] => {
                let asset = profile.assets.iter().find(|asset| asset.name == name);
                let asset = asset.ok_or(format!("{name} is unknown on {}", profile.name))?;
                Self::Withdraw {
                    amount: if wanted == "all" {
                        None
                    } else {
                        Some(amount(wanted, asset)?)
                    },
                    asset: *asset,
                    from: if from == "ethereum" {
                        From::Ethereum
                    } else {
                        From::Account(account(from)?)
                    },
                    to: read_address(to)?,
                }
            }
            ["keys"] => Self::Keys,
            ["deploy"] => Self::Deploy,
            ["mint", wanted, "for", number] => {
                let asset = profile.assets.iter().find(|asset| asset.for_tests);
                let asset = asset.ok_or("this is no test network, so nobody can make a token")?;
                Self::Mint {
                    amount: amount(wanted, asset)?,
                    account: account(number)?,
                }
            }
            ["exit"] => Self::Exit,
            [name, ..] => {
                let mut forms = HELP.lines().filter(|form| form.split(' ').next() == Some(name));
                return Err(match forms.next() {
                    Some(form) => format!(
                        "the command looks like this: {}",
                        form.split("   ").next().unwrap_or(form)
                    ),
                    None => format!("there is no command {name}. Type help to see all of them"),
                });
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: ChainProfile = ChainProfile::ARBITRUM_SEPOLIA;
    const TO: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

    #[test]
    fn every_command_is_understood() {
        let to = read_address(TO).unwrap();
        let asset = |name| *PROFILE.assets.iter().find(|asset| asset.name == name).unwrap();
        for (line, expected) in [
            ("help", Command::Help),
            ("  status ", Command::Status),
            ("offers 127.0.0.1:5", Command::Offers(Address::Here(5))),
            (
                "take 2 1.5",
                Command::Take {
                    offer: 2,
                    omb: 1_500_000_000,
                },
            ),
            (
                "take 2 1.5 OMB",
                Command::Take {
                    offer: 2,
                    omb: 1_500_000_000,
                },
            ),
            ("swaps", Command::Swaps),
            ("swap 7", Command::Swap(SwapId(7))),
            ("cancel 7", Command::Cancel(SwapId(7))),
            (&format!("payout 7 to {TO}"), Command::Payout(SwapId(7), to)),
            ("give-up 7", Command::GiveUp(SwapId(7))),
            ("resume 7", Command::Resume(SwapId(7))),
            (
                &format!("withdraw 0.5 USDC from 20 to {TO}"),
                Command::Withdraw {
                    amount: Some(500_000),
                    asset: asset("USDC"),
                    from: From::Account(20),
                    to,
                },
            ),
            (
                &format!("withdraw all ETH from ethereum to {TO}"),
                Command::Withdraw {
                    amount: None,
                    asset: asset("ETH"),
                    from: From::Ethereum,
                    to,
                },
            ),
            (
                "withdraw 3 OMB to F1",
                Command::WithdrawOmb {
                    amount: Some(3_000_000_000),
                    to: "F1".into(),
                },
            ),
            (
                "withdraw all OMB to F1",
                Command::WithdrawOmb {
                    amount: None,
                    to: "F1".into(),
                },
            ),
            ("keys", Command::Keys),
            ("deploy", Command::Deploy),
            (
                "mint 10 for 1",
                Command::Mint {
                    amount: 10_000_000,
                    account: 1,
                },
            ),
            ("exit", Command::Exit),
        ] {
            assert_eq!(Command::read(line, &PROFILE), Ok(Some(expected)), "{line}");
        }
        assert_eq!(Command::read("  ", &PROFILE), Ok(None));
    }

    #[test]
    fn mistakes_are_explained() {
        for (line, why) in [
            ("hello", "there is no command hello"),
            ("HELP", "there is no command HELP"),
            ("status now", "looks like this: status"),
            ("take 1", "looks like this: take N AMOUNT"),
            ("swap", "looks like this: swap N"),
            (
                "withdraw 1",
                "looks like this: withdraw AMOUNT ASSET from N to ADDRESS",
            ),
            ("take x 1", "x is no number of an offer"),
            ("take 1 0", "0 is no amount of OMB"),
            ("take 1 0.0000000001", "is no amount of OMB"),
            ("swap -1", "-1 is no number of a swap"),
            ("swap 4294967296", "is no number of a swap"),
            ("offers example.org", "example.org is no address of offers"),
            (&format!("payout 7 to {}", TO.replace('B', "b")), "typing error"),
            (&format!("withdraw 1 DOGE from 1 to {TO}"), "DOGE is unknown"),
            (&format!("withdraw 0 ETH from 1 to {TO}"), "0 is no amount of ETH"),
            (
                &format!("withdraw 0.0000001 USDC from 1 to {TO}"),
                "is no amount of USDC",
            ),
            (
                &format!("withdraw 1 ETH from 21 to {TO}"),
                "21 is no number of an account",
            ),
            (
                &format!("withdraw 1 ETH from 0 to {TO}"),
                "0 is no number of an account",
            ),
            ("withdraw x OMB to F1", "x is no amount of OMB"),
            ("mint 1 for x", "x is no number of an account"),
        ] {
            let error = Command::read(line, &PROFILE).unwrap_err();
            assert!(error.contains(why), "{line}: {error}");
        }
        let error = Command::read("mint 1 for 1", &ChainProfile::ARBITRUM_ONE).unwrap_err();
        assert!(error.contains("no test network"));
    }

    #[test]
    fn the_help_fits_on_a_screen() {
        assert!(HELP.lines().all(|line| line.len() <= 120));
    }
}
