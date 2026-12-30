// SPDX-License-Identifier: BSD-3-Clause
//! Ombre Exchange on the command line. `README.md` explains how to use it.

mod backup;
mod command;
mod files;
mod offer;
mod peer;
mod program;
mod settings;
mod start;
mod terminal;
mod text;
#[cfg(test)]
mod vectors;

use start::Options;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use swap_engine::ChainProfile;

const HELP: &str = "\
Ombre Exchange swaps OMB for ETH and stablecoins directly with another person.

ombre-exchange --testnet                  starts the program on the test networks: Arbitrum Sepolia and Ombre's testnet
ombre-exchange --testnet restore BACKUP   begins in a new folder with a backup and the 25 words of the wallet

--folder PATH         where the program keeps everything (without this: .ombre-exchange/testnet in your own folder)
--password-file PATH  a file with the password in its first line. Nobody else should be able to read it
--no-console          takes no commands, for example as a service
--regtest             private chains on this computer instead of the test networks
--version             the version of the program
--help                this text

While the program runs, type help to see its commands.";

/// What to do with these arguments.
enum Wanted {
    Text(String),
    Start(Box<Options>),
}

fn read_arguments(arguments: impl Iterator<Item = OsString>) -> Result<Wanted, String> {
    let mut arguments = arguments.peekable();
    if arguments.peek().is_none() {
        return Ok(Wanted::Text(HELP.into()));
    }
    let (mut profile, mut folder, mut password_file, mut restore) = (None, None, None, None);
    let mut console = true;
    while let Some(argument) = arguments.next() {
        let name = argument.to_str().unwrap_or_default().to_owned();
        let mut path = || {
            let path = arguments.next().map(PathBuf::from);
            path.ok_or(format!("{name} needs a path after it"))
        };
        match argument.to_str() {
            Some("--testnet") => profile = Some((ChainProfile::ARBITRUM_SEPOLIA, "testnet")),
            Some("--regtest") => profile = Some((ChainProfile::PRIVATE, "regtest")),
            Some("--folder") => folder = Some(path()?),
            Some("--password-file") => password_file = Some(path()?),
            Some("restore") => restore = Some(path()?),
            Some("--no-console") => console = false,
            Some("--version") => {
                return Ok(Wanted::Text(format!(
                    "ombre-exchange {}",
                    env!("CARGO_PKG_VERSION")
                )));
            }
            Some("--help") => return Ok(Wanted::Text(HELP.into())),
            _ => {
                return Err(format!(
                    "{} is unknown. --help shows what is possible",
                    argument.display()
                ));
            }
        }
    }
    let Some((profile, network)) = profile else {
        return Err("this version cannot swap real money yet. Try it with --testnet".into());
    };
    let usual = || Some(std::env::home_dir()?.join(".ombre-exchange").join(network));
    Ok(Wanted::Start(Box::new(Options {
        profile,
        folder: folder.or_else(usual).ok_or("name a folder with --folder")?,
        password_file,
        console,
        restore,
    })))
}

fn run() -> Result<(), String> {
    match read_arguments(std::env::args_os().skip(1))? {
        Wanted::Text(text) => println!("{text}"),
        Wanted::Start(options) => {
            if let Some(program) = start::start(&options)? {
                program.run()?;
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ombre-exchange: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn read(line: &str) -> Result<Wanted, String> {
        read_arguments(line.split_whitespace().map(OsString::from))
    }

    fn options(line: &str) -> Box<Options> {
        match read(line) {
            Ok(Wanted::Start(options)) => options,
            Ok(Wanted::Text(text)) => panic!("{text}"),
            Err(error) => panic!("{error}"),
        }
    }

    fn text(line: &str) -> String {
        match read(line) {
            Ok(Wanted::Text(text)) => text,
            _ => panic!("{line}"),
        }
    }

    #[test]
    fn the_arguments_say_what_to_do() {
        let simple = options("--testnet");
        assert!(simple.profile == ChainProfile::ARBITRUM_SEPOLIA && simple.console);
        assert!(simple.folder.ends_with(".ombre-exchange/testnet") && simple.folder.is_absolute());
        assert!(simple.password_file.is_none() && simple.restore.is_none());
        let all = options("--no-console --folder f --password-file p restore b --regtest");
        assert!(all.profile == ChainProfile::PRIVATE && !all.console);
        assert_eq!(all.folder, Path::new("f"));
        assert_eq!(all.password_file.as_deref(), Some(Path::new("p")));
        assert_eq!(all.restore.as_deref(), Some(Path::new("b")));
        assert!(options("--regtest").folder.ends_with(".ombre-exchange/regtest"));
        assert_eq!(text(""), HELP);
        assert_eq!(text("--testnet --help"), HELP);
        assert_eq!(text("--version"), "ombre-exchange 0.1.0");
    }

    #[test]
    fn nothing_starts_with_wrong_arguments() {
        for (line, why) in [
            ("--folder f", "cannot swap real money"),
            ("--mainnet", "--mainnet is unknown"),
            ("--testnet now", "now is unknown"),
            ("--testnet --folder", "--folder needs a path"),
            ("--testnet restore", "restore needs a path"),
        ] {
            let error = read(line).err().unwrap_or_default();
            assert!(error.contains(why), "{line}: {error}");
        }
    }
}
