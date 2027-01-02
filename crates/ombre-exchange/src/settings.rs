// SPDX-License-Identifier: BSD-3-Clause
//! The settings of the user: a text file with one `name = value` in each line.

use crate::offer::Offer;
use crate::peer;
use crate::text::{read_omb, show_omb};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use swap_engine::{ChainProfile, Limits};
use swap_keys::Network;
use swap_nodes::Login;

/// What a new settings file contains.
pub const TEMPLATE: &str = include_str!("settings.txt");

/// The most swaps at the same time. Each one has an account of its own.
pub const MOST_SWAPS: u32 = 20;

pub struct Settings {
    pub wallet_program: PathBuf,
    pub ombred_port: u16,
    pub ombred_login: Option<Login>,
    pub sources: Vec<String>,
    pub ethereum_source: Option<String>,
    pub algorand_sources: Vec<String>,
    /// The port of a SOCKS5 proxy, through which all these sources are asked.
    pub proxy: Option<u16>,
    /// Who signs the checkpoints of a private Ombre. The profile knows that of all others.
    pub test_signers: Vec<String>,
    pub backup: Option<PathBuf>,
    pub limits: Limits,
    pub offers: Vec<Offer>,
    /// Where others reach this program, if there are offers.
    pub listen: u16,
    /// Where Tor waits for programs that want to use it.
    pub tor: u16,
    /// How many seconds pass between two looks at the chains.
    pub pause: u64,
}

impl Settings {
    pub fn read(text: &str, profile: &ChainProfile) -> Result<Self, String> {
        let mut lines: BTreeMap<&str, Vec<Line>> = BTreeMap::new();
        for (number, line) in (1..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, value) = line
                .split_once('=')
                .ok_or(format!("line {number}: this is not `name = value`"))?;
            let value = value.trim();
            let values = lines.entry(name.trim()).or_default();
            // An empty value is no value.
            if !value.is_empty() {
                values.push(Line { number, value });
            }
        }
        // Each of these takes its lines out. What is left at the end is a mistake.
        let mut all = |name: &str| lines.remove(name).unwrap_or_default();
        let texts = |lines: &[Line<'_>]| lines.iter().map(|line| line.value.to_owned()).collect();
        let (sources, algorand_sources) = (texts(&all("source")), texts(&all("algorand-source")));
        // As the option of ombred with the same name, this works only on a private network.
        let test_signers = if profile.network == Network::Regtest {
            texts(&all("test-signer-list"))
        } else {
            Vec::new()
        };
        let least = profile.times[0].confirmations;
        let (rules, offers) = (all("confirmations"), all("offer"));
        let mut one = |name: &str| match all(name)[..] {
            [] => Ok(None),
            [line] => Ok(Some(line)),
            [_, line, ..] => Err(line.wrong(&format!("there can be only one `{name}`"))),
        };
        let text = |line: Option<Line<'_>>| line.map(|line| line.value.to_owned());

        let wallet_program = text(one("wallet-program")?).unwrap_or("ombre-wallet-rpc".into());
        let ombred_port = one("ombred-port")?.ok_or("`ombred-port` is missing")?.port()?;
        let login = one("ombred-login")?.map(|line| {
            let login = line.value.split_once(':');
            let (user, password) = login.ok_or(line.wrong("this is not `name:password`"))?;
            Ok::<_, String>(Login {
                user: user.into(),
                password: password.to_owned().into(),
            })
        });
        let ombred_login = login.transpose()?;
        let ethereum_source = text(one("ethereum-source")?);
        let proxy = one("proxy")?.map(Line::port).transpose()?;
        let backup = text(one("backup")?).map(PathBuf::from);
        let line = one("most-omb")?.ok_or("`most-omb` is missing")?;
        let omb_per_swap = read_omb(line.value).ok_or(line.wrong("this is no amount of OMB"))?;
        let mut number = |name, usual, possible| one(name)?.map_or(Ok(usual), |line| line.number(possible));
        let swaps = number("swaps", 1, 1..=MOST_SWAPS.into())? as usize;
        let pause = number("pause", 20, 1..=300)?;
        let mut port = |name, usual| one(name)?.map_or(Ok(usual), Line::port);
        let (listen, tor) = (port("listen", peer::PORT)?, port("tor", 9050)?);
        if let Some((name, line)) = lines
            .iter()
            .find_map(|(name, lines)| Some((name, lines.first()?)))
        {
            return Err(line.wrong(&format!("there is no setting `{name}`")));
        }

        let mut limits = Limits {
            omb_per_swap,
            swaps,
            confirmations: vec![(0, least)],
        };
        for line in rules {
            let words: Vec<&str> = line.value.split_whitespace().collect();
            let rule = match words[..] {
                [count, "from", omb, "OMB"] => count.parse().ok().zip(read_omb(omb)),
                _ => None,
            };
            let (count, omb) = rule.ok_or(line.wrong("this is not like `60 from 50 OMB`"))?;
            if profile.times(count).is_none() {
                return Err(line.wrong("this number of confirmations is not possible"));
            }
            limits.confirmations.push((omb, count));
        }
        let mut read = Vec::new();
        for line in offers {
            let offer = Offer::read(line.value, profile).map_err(|error| line.wrong(&error))?;
            if offer.most > omb_per_swap {
                let most = show_omb(omb_per_swap);
                return Err(line.wrong(&format!(
                    "this is more than `most-omb` allows in one swap: {most}"
                )));
            }
            if offer.confirmations < limits.least_confirmations(offer.most) {
                return Err(line.wrong("`confirmations` wants more of them for the largest amount"));
            }
            read.push(offer);
        }
        Ok(Self {
            wallet_program: wallet_program.into(),
            ombred_port,
            ombred_login,
            sources,
            ethereum_source,
            algorand_sources,
            proxy,
            test_signers,
            backup,
            limits,
            offers: read,
            listen,
            tor,
            pause,
        })
    }
}

/// The value in one line of the file.
#[derive(Clone, Copy)]
struct Line<'a> {
    number: usize,
    value: &'a str,
}

impl Line<'_> {
    fn wrong(&self, why: &str) -> String {
        format!("line {}: {why}", self.number)
    }

    fn number(self, possible: RangeInclusive<u64>) -> Result<u64, String> {
        let number = self.value.parse().ok().filter(|number| possible.contains(number));
        let (least, most) = possible.into_inner();
        number.ok_or(self.wrong(&format!("this is no number from {least} to {most}")))
    }

    fn port(self) -> Result<u16, String> {
        self.number(1..=65_535).map(|port| port as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const PROFILE: ChainProfile = ChainProfile::ARBITRUM_SEPOLIA;

    fn read(text: &str) -> Result<Settings, String> {
        Settings::read(text, &PROFILE)
    }

    #[test]
    fn a_new_file_is_a_good_start() {
        let settings = read(TEMPLATE).unwrap();
        assert_eq!(
            (settings.ombred_port, settings.listen, settings.tor),
            (29_744, 28_750, 9050)
        );
        assert!(settings.sources.len() == 3 && settings.ethereum_source.is_some());
        assert!(settings.algorand_sources.len() == 1 && settings.proxy.is_none());
        assert_eq!((settings.limits.swaps, settings.pause), (1, 20));
        assert_eq!(settings.limits.confirmations, [(0, 20)]);
        assert!(settings.offers.is_empty() && settings.backup.is_none() && settings.ombred_login.is_none());
        // The examples in it work, too.
        let examples = TEMPLATE.lines().map(|line| match line.strip_prefix('#') {
            Some(example) if !example.starts_with(' ') => example,
            _ => line,
        });
        let settings = read(&examples.collect::<Vec<_>>().join("\n")).unwrap();
        assert_eq!(
            (settings.offers.len(), settings.limits.confirmations.len()),
            (2, 2)
        );
        assert!(settings.backup.is_some() && settings.ombred_login.is_some());
        assert_eq!((settings.algorand_sources.len(), settings.proxy), (2, Some(9050)));
        // Everybody can reach all of these servers.
        let servers = settings.sources.iter().chain(&settings.ethereum_source);
        let mut servers = servers.chain(&settings.algorand_sources);
        assert!(servers.all(|server| server.starts_with("https://")));
    }

    #[test]
    fn every_setting_is_read() {
        let text = "
            # a comment
            ombred-port=21000
            ombred-login = me:a:b = c
            wallet-program = /a folder/ombre-wallet-rpc
            source = http://127.0.0.1:1/a=b
            source = https://b
            ethereum-source = https://c
            algorand-source = https://d
            algorand-source = https://e/f X-Key: a=b
            proxy = 1080
            backup = /media/a stick
            most-omb = 12.5
            swaps = 20
            confirmations = 60 from 10 OMB
            confirmations = 120 from 100 OMB
            offer = sell 1 to 9 OMB at 1 tUSDT
            offer = buy 1 to 12.5 OMB at 1 ETH with 60 confirmations
            listen = 1
            tor = 65535
            pause = 1
        ";
        let settings = read(text).unwrap();
        assert_eq!(
            (settings.ombred_port, settings.listen, settings.tor),
            (21_000, 1, 65_535)
        );
        let login = settings.ombred_login.unwrap();
        assert_eq!((&*login.user, &**login.password), ("me", "a:b = c"));
        assert_eq!(settings.wallet_program, Path::new("/a folder/ombre-wallet-rpc"));
        assert_eq!(settings.sources, ["http://127.0.0.1:1/a=b", "https://b"]);
        assert_eq!(settings.ethereum_source.as_deref(), Some("https://c"));
        assert_eq!(settings.algorand_sources, ["https://d", "https://e/f X-Key: a=b"]);
        assert_eq!(settings.proxy, Some(1080));
        assert_eq!(settings.backup.as_deref(), Some(Path::new("/media/a stick")));
        assert_eq!(
            (settings.limits.omb_per_swap, settings.limits.swaps),
            (12_500_000_000, 20)
        );
        assert_eq!(settings.limits.least_confirmations(9_999_999_999), 20);
        assert_eq!(settings.limits.least_confirmations(10_000_000_000), 60);
        assert_eq!(settings.limits.least_confirmations(100_000_000_000), 120);
        assert_eq!((settings.offers.len(), settings.pause), (2, 1));
    }

    #[test]
    fn only_a_private_network_has_signers_in_its_settings() {
        let text =
            "ombred-port = 5\nmost-omb = 10\ntest-signer-list = 1:0:2:3:4\ntest-signer-list = 2:5:2:3:4";
        let signers = |profile| Settings::read(text, &profile).map(|settings| settings.test_signers);
        let private = signers(ChainProfile::PRIVATE).unwrap();
        assert_eq!(private, ["1:0:2:3:4", "2:5:2:3:4"]);
        for public in [ChainProfile::ARBITRUM_SEPOLIA, ChainProfile::ARBITRUM_ONE] {
            let error = signers(public).unwrap_err();
            assert_eq!(error, "line 3: there is no setting `test-signer-list`");
        }
    }

    #[test]
    fn mistakes_are_named_with_their_line() {
        let base = "ombred-port = 5\nmost-omb = 10\n";
        assert!(read(base).is_ok());
        assert!(read(&format!("{base}backup =\nbackup = x\nsource =")).is_ok());
        for (line, why) in [
            ("nonsense", "line 3: this is not `name = value`"),
            ("port = 5", "line 3: there is no setting `port`"),
            ("most-omb = 5", "line 3: there can be only one `most-omb`"),
            ("listen = 0", "line 3: this is no number from 1 to 65535"),
            ("tor = 65536", "this is no number from 1 to 65535"),
            ("tor = x", "this is no number from 1 to 65535"),
            (
                "proxy = 127.0.0.1:9050",
                "line 3: this is no number from 1 to 65535",
            ),
            ("proxy = 1\nproxy = 2", "line 4: there can be only one `proxy`"),
            ("ombred-login = me", "this is not `name:password`"),
            ("swaps = 0", "this is no number from 1 to 20"),
            ("swaps = 21", "this is no number from 1 to 20"),
            ("pause = 301", "this is no number from 1 to 300"),
            ("confirmations = 60", "this is not like `60 from 50 OMB`"),
            ("confirmations = 50 from 1 OMB", "is not possible"),
            (
                "offer = sell 1 to 11 OMB at 1 USDC",
                "more than `most-omb` allows in one swap: 10 OMB",
            ),
            ("offer = sell 1 to 2", "line 3: an offer looks like this"),
            (
                "offer = sell 1 to 9 OMB at 1 USDC\nconfirmations = 60 from 9 OMB",
                "line 3: `confirmations` wants more",
            ),
        ] {
            let error = read(&format!("{base}{line}")).err().expect(line);
            assert!(error.contains(why), "{line}: {error}");
        }
        for (text, why) in [
            ("most-omb = 1", "`ombred-port` is missing"),
            ("ombred-port = 1", "`most-omb` is missing"),
            (
                "ombred-port = 1\nmost-omb = x",
                "line 2: this is no amount of OMB",
            ),
        ] {
            let error = read(text).err().expect(text);
            assert!(error.contains(why), "{text}: {error}");
        }
    }
}
