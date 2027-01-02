// SPDX-License-Identifier: BSD-3-Clause
//! Ombre's own wallet program, `ombre-wallet-rpc`, as a child process that nobody else can use.

use crate::rpc::{Failure, Login, Server};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::ops::RangeInclusive;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use swap_engine::NoAnswer;
use swap_keys::Network;

/// A wallet that has not been used for months needs some minutes for all the blocks in between. If this is too short,
/// it goes on with them all the same, and the next request finds it further ahead.
const TIMEOUT: Duration = Duration::from_secs(600);
const START_LIMIT: Duration = Duration::from_secs(60);
const END_LIMIT: Duration = Duration::from_secs(60);

/// Runs a program until the other end of the standard input is closed. That also happens when this process is killed.
/// If the program ends by itself, the shell ends as well.
const UNTIL_THE_PARENT_ENDS: &str = r#"
exec 3<&0
"$@" 3<&- & child=$!
{ read _; kill "$child"; } <&3 &
wait "$child"
kill "$!" 2>/dev/null
"#;

/// Where the user's own Ombre node is, and how to run the wallets.
pub struct OmbreSettings {
    /// The program `ombre-wallet-rpc`.
    pub wallet_program: PathBuf,
    /// The port of `ombred` on this computer.
    pub node_port: u16,
    /// The login, if `ombred` asks for one.
    pub node_login: Option<Login>,
    /// The Ombre network of the node.
    pub network: Network,
    /// Who signs the checkpoints of that network, as in the profile. If nobody does, only the confirmations count.
    pub signers: Vec<String>,
    /// Up to three nodes of Algorand, which can read what the signers have decided: `URL`, or `URL NAME: KEY` with a
    /// header. Without any, the signatures alone count.
    pub algorand: Vec<String>,
    /// The port of a SOCKS5 proxy on this computer, through which these nodes are asked.
    pub proxy: Option<u16>,
    /// A folder for the wallets and their logs. It is made if it does not exist.
    pub folder: PathBuf,
    /// The wallets listen on two free ports among these.
    pub ports: RangeInclusive<u16>,
}

/// One running `ombre-wallet-rpc`. It has at most one wallet open at a time.
pub(crate) struct Wallet {
    /// The shell that runs it.
    process: Child,
    server: Server,
    files: PathBuf,
}

impl Wallet {
    /// Starts the program. Its files go into `folder` of the settings, under this name.
    ///
    /// If its wallets remember rings, they take the same decoys whenever they have to spend an output again. Two
    /// different rings could give the output away. But if Ombre has undone blocks, and the output is at another place
    /// now, a wallet that finds its old ring there cannot spend it at all.
    pub(crate) fn start(
        settings: &OmbreSettings,
        name: &str,
        remember_rings: bool,
    ) -> Result<Self, NoAnswer> {
        let folder = settings.folder.join(name);
        let failed = |error: io::Error| NoAnswer(format!("{}: {error}", folder.display()));
        // The program has no option for that. But if there cannot be a folder for its rings, it works without them.
        let rings = if remember_rings {
            folder.join("ringdb")
        } else {
            "/dev/null/none".into()
        };
        let mut private = fs::DirBuilder::new();
        private
            .recursive(true)
            .mode(0o700)
            .create(folder.join("wallets"))
            .map_err(failed)?;
        loop {
            let port = free_port(&settings.ports)?;
            match Self::start_at(settings, &folder, &rings, port) {
                // Somebody else was faster and has the port now.
                Err(_) if !is_free(port) => {}
                result => return result,
            }
        }
    }

    fn start_at(settings: &OmbreSettings, folder: &Path, rings: &Path, port: u16) -> Result<Self, NoAnswer> {
        let failed = |error: io::Error| NoAnswer(format!("{}: {error}", folder.display()));
        let (files, output) = (folder.join("wallets"), folder.join("output.txt"));
        let file = File::create(&output).map_err(failed)?;
        let login = Login::random()?;
        let network: &[&str] = match settings.network {
            Network::Mainnet => &[],
            Network::Testnet => &["--testnet"],
            Network::Stagenet => &["--stagenet"],
            // A private network has other rules than the wallet expects.
            Network::Regtest => &["--allow-mismatched-daemon-version"],
        };
        let mut command = Command::new("sh");
        command
            .args(["-c", UNTIL_THE_PARENT_ENDS, "sh"])
            .arg(&settings.wallet_program)
            .args(network)
            .args(["--rpc-bind-ip", "127.0.0.1", "--rpc-bind-port", &port.to_string()])
            .args(["--daemon-address", &format!("127.0.0.1:{}", settings.node_port)])
            // Everything stays on this computer. With TLS, each start would also take seconds to make a certificate.
            .args([
                "--rpc-ssl",
                "disabled",
                "--daemon-ssl",
                "disabled",
                "--trusted-daemon",
            ])
            .args(["--no-initial-sync", "--log-level", "0"])
            .arg("--wallet-dir")
            .arg(&files)
            .arg("--shared-ringdb-dir")
            .arg(rings)
            .arg("--log-file")
            .arg(folder.join("wallet.log"))
            // Other users of this computer can see the command line of a process, but not this.
            .env_clear()
            .env("RPC_LOGIN", format!("{}:{}", login.user, *login.password))
            .env("HOME", folder)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(file.try_clone().map_err(failed)?)
            .stderr(file)
            // Ctrl+C in a terminal goes to this program alone. It ends the wallet when it is ready for that.
            .process_group(0);
        let process = command.spawn().map_err(failed)?;
        let url = format!("http://127.0.0.1:{port}");
        let mut wallet = Self {
            process,
            server: Server::new(&url, "/json_rpc", Some(login), TIMEOUT)?,
            files,
        };
        wallet.wait_for_start(&output)?;
        Ok(wallet)
    }

    /// Waits until the program has the port. Before that, somebody else could listen there and get the requests.
    fn wait_for_start(&mut self, output: &Path) -> Result<(), NoAnswer> {
        let end = Instant::now() + START_LIMIT;
        loop {
            let text = fs::read(output).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            if text.contains("Starting wallet RPC server") {
                return Ok(self.call("get_version", json!({})).map(drop)?);
            }
            // The program ends with one of the first two texts. The last one comes if there is no such program.
            let failed = ["Failed to initialize wallet RPC", "initialization failed"];
            let failed = failed.iter().any(|error| text.contains(error)) || text.starts_with("sh: ");
            if failed || Instant::now() > end {
                let last = text.lines().rev().find(|line| !line.trim().is_empty());
                let last = last.unwrap_or("no output");
                return Err(NoAnswer(format!("ombre-wallet-rpc did not start: {last}")));
            }
            sleep(Duration::from_millis(20));
        }
    }

    pub(crate) fn call(&mut self, method: &str, parameters: Value) -> Result<Value, Failure> {
        self.server.call(method, parameters)
    }

    /// Reads all new blocks of the node. If more than 100 have changed, the wallet does not go on by itself, because a
    /// false node could show it another chain. This one belongs to the user, and a signed checkpoint can lead it to
    /// another chain even after a long time. So the wallet reads everything again.
    pub(crate) fn refresh(&mut self) -> Result<(), NoAnswer> {
        match self.call("refresh", json!({})) {
            Err(Failure::Refused { message, .. }) if message.starts_with("reorg exceeds maximum") => {
                self.call("rescan_blockchain", json!({}))?;
            }
            result => drop(result?),
        }
        Ok(())
    }

    /// Whether the program has ended, for example because the computer had no memory left for it. Its port says nothing
    /// about that, because another program can have it by now.
    pub(crate) fn is_gone(&mut self) -> bool {
        matches!(self.process.try_wait(), Ok(Some(_)))
    }

    pub(crate) fn error(&self, what: &str) -> NoAnswer {
        NoAnswer(format!("{}: {what}", self.server.url()))
    }

    /// Whether there is a wallet with this name.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.files.join(format!("{name}.keys")).exists()
    }

    /// Deletes a wallet that can be made again.
    pub(crate) fn delete(&self, name: &str) -> Result<(), NoAnswer> {
        for file in [
            name.to_owned(),
            format!("{name}.keys"),
            format!("{name}.address.txt"),
        ] {
            match fs::remove_file(self.files.join(&file)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(NoAnswer(format!("{file}: {error}")));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn is_free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// A free port. The search begins anywhere, so that two programs rarely find the same one.
fn free_port(ports: &RangeInclusive<u16>) -> Result<u16, NoAnswer> {
    let mut random = [0; 2];
    getrandom::fill(&mut random).map_err(|error| NoAnswer(format!("no random numbers: {error}")))?;
    let ports: Vec<u16> = ports.clone().collect();
    let begin = usize::from(u16::from_le_bytes(random)) % ports.len().max(1);
    let port = ports
        .iter()
        .cycle()
        .skip(begin)
        .take(ports.len())
        .find(|port| is_free(**port));
    port.copied().ok_or(NoAnswer(format!(
        "no free port from {:?} to {:?}",
        ports.first(),
        ports.last()
    )))
}

impl Drop for Wallet {
    /// Lets the program save its wallet and end.
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let end = Instant::now() + END_LIMIT;
        while matches!(self.process.try_wait(), Ok(None)) && Instant::now() < end {
            sleep(Duration::from_millis(10));
        }
    }
}
