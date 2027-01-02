// SPDX-License-Identifier: BSD-3-Clause
//! Everything that happens before the program is ready: the settings, the wallet with all keys, and the journal.
//!
//! The only secret that the user has to keep are the 25 words of the program's own Ombre wallet. The keys of the
//! accounts and of the backup follow from them.

use crate::backup::{self, Backup};
use crate::files;
use crate::program::{Parts, Program};
use crate::settings::{MOST_SWAPS, Settings, TEMPLATE};
use crate::terminal::{Terminal, now};
use crate::text::show_time;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use swap_engine::*;
use swap_keys::{account_key, backup_key};
use swap_nodes::{Accounts, EvmNodes, OmbreNodes, OmbreSettings};
use zeroize::Zeroizing;

/// The user's wallet has this name.
const WALLET: &str = "wallet";
/// A new wallet can have OMB from so many blocks before its beginning on. Ombre could undo that many.
const BLOCKS_BEFORE: u64 = 100;

/// What the user has named when starting the program.
pub struct Options {
    pub profile: ChainProfile,
    pub folder: PathBuf,
    pub password_file: Option<PathBuf>,
    /// Whether the user can type something.
    pub console: bool,
    /// Begin with this backup.
    pub restore: Option<PathBuf>,
}

/// Prepares everything. `None`: the user has to read the new settings first.
pub fn start(options: &Options) -> Result<Option<Program>, String> {
    let (folder, profile) = (&options.folder, options.profile);
    let mut terminal = Terminal::new(options.console);
    files::private_folder(folder).map_err(|error| wrong(folder, error))?;
    let Some(mut settings) = read_settings(folder, &profile, &terminal)? else {
        return Ok(None);
    };
    terminal.log_to(&folder.join("log.txt"))?;

    let (journal_file, height_file) = (folder.join("journal.db"), folder.join("wallet-height.txt"));
    let wallets = folder.join("ombre");
    let has_wallet = wallets
        .join("own/wallets")
        .join(format!("{WALLET}.keys"))
        .exists();
    let begin = match (&options.restore, has_wallet, journal_file.exists()) {
        (Some(file), false, false) => Begin::Restore(fs::read(file).map_err(|error| wrong(file, error))?),
        (Some(_), ..) => {
            return Err(format!(
                "{} is in use already. Name a new folder with --folder to restore a backup",
                folder.display()
            ));
        }
        (None, true, false) => {
            return Err(format!(
                "{} is missing, but there is a wallet. Without the journal, the program does not know what is going \
                 on. Restore a backup into a new folder",
                journal_file.display()
            ));
        }
        (None, true, true) => Begin::GoOn(open(&journal_file)?),
        (None, false, _) => {
            let journal = open(&journal_file)?;
            if !journal.entries(0).map_err(|error| error.to_string())?.is_empty() {
                return Err(format!(
                    "there is no wallet in {}. Restore a backup into a new folder",
                    wallets.display()
                ));
            }
            Begin::New(journal)
        }
    };

    let signers = profile.signers.iter().map(ToString::to_string);
    let signers: Vec<String> = signers.chain(settings.test_signers.clone()).collect();
    if !signers.is_empty() && settings.algorand_sources.is_empty() {
        terminal.say(
            "There is no `algorand-source` in the settings. So for Ombre's checkpoints, the program relies on the \
             signatures alone.",
        );
    }
    let mut ombre = OmbreNodes::start(OmbreSettings {
        wallet_program: at_home(&settings.wallet_program),
        node_port: settings.ombred_port,
        node_login: settings.ombred_login.take(),
        network: profile.network,
        signers,
        algorand: settings.algorand_sources.clone(),
        proxy: settings.proxy,
        folder: wallets.clone(),
        ports: 26_000..=26_999,
    })
    .map_err(|error| error.0)?;
    let password = |new| read_password(&terminal, options.password_file.as_deref(), new);
    let (journal, password, height) = match begin {
        Begin::GoOn(journal) => {
            let password = password(false)?;
            ombre
                .open_wallet(WALLET, &password)
                .map_err(|error| format!("your wallet does not open: {}", error.0))?;
            // Without the file, a wallet that is restored has to read more blocks, and that is all.
            let height = fs::read_to_string(&height_file)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            (journal, password, height.unwrap_or(0))
        }
        Begin::New(journal) => {
            terminal.show(WELCOME);
            let node = ombre
                .node()
                .map_err(|error| format!("your Ombre node must run first: {}", error.0))?;
            let height = node.height.saturating_sub(BLOCKS_BEFORE);
            let password = password(true)?;
            ombre.create_wallet(WALLET, &password).map_err(|error| error.0)?;
            write_height(&height_file, height)?;
            terminal.show(&about_words(&ombre.words().map_err(|error| error.0)?, height));
            if options.console {
                terminal.ask("Press Enter when you have written them down.")?;
            }
            (journal, password, height)
        }
        Begin::Restore(bytes) => {
            let restored = (|| {
                let height = backup::height(&bytes)?;
                let words = terminal
                    .ask("Type the 25 words of the wallet that belongs to this backup, in one line:")?;
                let words = Zeroizing::new(
                    words
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase(),
                );
                let password = password(true)?;
                let made = ombre.restore_wallet(WALLET, &password, &words, height);
                made.map_err(|error| error.0)?;
                let key = backup_key(&*ombre.spend_key().map_err(|error| error.0)?);
                Ok::<_, String>((backup::entries(&bytes, &key)?, password, height))
            })();
            let (entries, password, height) = match restored {
                Ok(restored) => restored,
                Err(error) => {
                    // Nothing was in the folder before, so the user can try it again with the same one.
                    drop(ombre);
                    let _ = fs::remove_dir_all(&wallets);
                    return Err(error);
                }
            };
            write_height(&height_file, height)?;
            // The journal comes last. As long as it is missing, nothing goes on with a part of all this.
            let journal = Journal::restore(&journal_file, &entries).map_err(|error| error.to_string())?;
            let last = journal.last_time().map_err(|error| error.to_string())?;
            terminal.say(&format!(
                "The backup is restored, with {} entries. The last one is from {}. If the old program has run after \
                 that, something is missing.",
                entries.len(),
                last.map_or("nobody knows when".into(), show_time)
            ));
            terminal.say(
                "From now on, never start the old program with these swaps again. Two of them would get into each \
                 other's way, and you could lose what you have paid.",
            );
            (journal, password, height)
        }
    };

    let spend_key = ombre.spend_key().map_err(|error| error.0)?;
    let mut keys = Accounts::default();
    let accounts = (1..=MOST_SWAPS).map(|number| keys.add(account_key(&spend_key, number)));
    let accounts: Option<Vec<_>> = accounts.collect();
    let accounts = accounts.ok_or("the wallet gives no keys for the accounts")?;
    let sources: Vec<&str> = settings.sources.iter().map(String::as_str).collect();
    let evm = EvmNodes::through_proxy(settings.proxy, profile, &sources, keys);
    let mut evm = evm.map_err(|error| error.0)?;
    match &settings.ethereum_source {
        Some(source) => evm = evm.through_ethereum(source, accounts[0]).map_err(|error| error.0)?,
        None => terminal.say(&format!(
            "There is no `ethereum-source` in the settings. If {} stops for long during a swap, you could lose your \
             payment.",
            profile.name
        )),
    }
    let address = ombre.address().map_err(|error| error.0)?;
    let backup = settings.backup.as_ref().map(|place| {
        // Everybody can see the name, so it holds only a part of the address.
        let name = format!("ombre-exchange-{}.backup", address.get(..8).unwrap_or_default());
        Backup::new(at_home(place).join(name), backup_key(&spend_key), height)
    });
    let engine = Engine::open(journal, profile, settings.limits.clone(), now());
    Ok(Some(Program::new(Parts {
        engine: engine.map_err(|error| error.to_string())?,
        terminal,
        folder: folder.clone(),
        settings,
        profile,
        evm,
        ombre,
        backup,
        accounts,
        password,
        height,
    })))
}

/// Where the program begins.
enum Begin {
    /// It has everything from before.
    GoOn(Journal),
    /// It has nothing yet.
    New(Journal),
    /// It gets this backup.
    Restore(Vec<u8>),
}

const WELCOME: &str = "\
Ombre Exchange swaps OMB for ETH and stablecoins directly with another person. There is no company in between, no
account and no registration, and nobody else ever holds your money. This version only works on test networks, where
nothing is worth anything.

The program has an Ombre wallet of its own, and accounts for ETH and tokens. You put into them what you want to swap.";

/// The 25 words, and why they matter.
pub fn about_words(words: &str, height: u64) -> String {
    let words: Vec<&str> = words.split_whitespace().collect();
    let rows = words.chunks(5).map(|row| format!("    {}", row.join(" ")));
    format!(
        "Whoever has these 25 words has your wallet and all your accounts. Write them down on paper, in this order, \
         and keep them safe. Nobody can help you without them.\n\n{}\n\nThe wallet begins at block {height}.\n",
        rows.collect::<Vec<_>>().join("\n")
    )
}

fn wrong(path: &Path, error: impl core::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

/// Reads the settings, or writes a new file for the user.
fn read_settings(
    folder: &Path,
    profile: &ChainProfile,
    terminal: &Terminal,
) -> Result<Option<Settings>, String> {
    let path = folder.join("settings.txt");
    match fs::read_to_string(&path) {
        Ok(text) => {
            let settings = Settings::read(&text, profile);
            settings.map(Some).map_err(|error| wrong(&path, error))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            files::write_private(&path, TEMPLATE.as_bytes()).map_err(|error| wrong(&path, error))?;
            terminal.show(&format!(
                "{} is new. Read it, change what you need, and start the program again.",
                path.display()
            ));
            Ok(None)
        }
        Err(error) => Err(wrong(&path, error)),
    }
}

/// Opens the journal. That also makes sure that no other program uses the same folder.
fn open(path: &Path) -> Result<Journal, String> {
    Journal::open(path).map_err(|error| {
        let error = error.to_string();
        if error.contains("locked") {
            format!("another program is using {}", path.display())
        } else {
            wrong(path, error)
        }
    })
}

fn write_height(path: &Path, height: u64) -> Result<(), String> {
    fs::write(path, format!("{height}\n")).map_err(|error| wrong(path, error))
}

fn read_password(terminal: &Terminal, file: Option<&Path>, new: bool) -> Result<Zeroizing<String>, String> {
    let password = match file {
        Some(path) => {
            let text = Zeroizing::new(fs::read_to_string(path).map_err(|error| wrong(path, error))?);
            Zeroizing::new(text.lines().next().unwrap_or_default().to_owned())
        }
        None if new => {
            let password = terminal.ask_secretly("Choose a password for the wallet of this program:")?;
            if *terminal.ask_secretly("Type it again:")? != *password {
                return Err("the two passwords are different".into());
            }
            password
        }
        None => terminal.ask_secretly("Password:")?,
    };
    // Ombre's wallet program takes the second one for one of its options.
    if password.is_empty() || password.starts_with('-') {
        return Err("a password cannot be empty, and it cannot begin with -".into());
    }
    Ok(password)
}

/// A path in which `~` stands for the user's own folder.
fn at_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}
