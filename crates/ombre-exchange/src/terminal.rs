// SPDX-License-Identifier: BSD-3-Clause
//! What the user types and reads.

use crate::peer::{Line, News};
use crate::text::show_time;
use std::fs::{File, OpenOptions};
use std::io::{IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// Something that happens outside of this program.
pub enum Event {
    /// The user has typed this line.
    Typed(Zeroizing<String>),
    /// The user wants to type nothing more.
    End,
    /// A connection has news.
    Peer(Line, News),
}

pub struct Terminal {
    events: Receiver<Event>,
    sender: Sender<Event>,
    /// Whether the user can type something.
    console: bool,
    log: Option<File>,
}

impl Terminal {
    pub fn new(console: bool) -> Self {
        let (sender, events) = channel();
        let typed = sender.clone();
        if console {
            std::thread::spawn(move || {
                for line in std::io::stdin().lines().map_while(Result::ok) {
                    if typed.send(Event::Typed(line.into())).is_err() {
                        return;
                    }
                }
                let _ = typed.send(Event::End);
            });
        }
        Self {
            events,
            sender,
            console,
            log: None,
        }
    }

    /// Whether the user can type something.
    pub fn has_console(&self) -> bool {
        self.console
    }

    /// From now on, everything that [`Terminal::say`] writes also goes into this file.
    pub fn log_to(&mut self, path: &Path) -> Result<(), String> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path);
        self.log = Some(file.map_err(|error| format!("{}: {error}", path.display()))?);
        Ok(())
    }

    /// The way for others to add events.
    pub fn sender(&self) -> Sender<Event> {
        self.sender.clone()
    }

    /// The next event, or `None` if there is none for so long.
    pub fn next(&self, patience: Duration) -> Option<Event> {
        self.events.recv_timeout(patience).ok()
    }

    /// Writes something that only the user may see, or only wants to see now. If nobody can read it any more, the
    /// swaps still go on.
    pub fn show(&self, text: &str) {
        let _ = writeln!(std::io::stdout(), "{}", harmless(text));
    }

    /// Writes something that has happened.
    pub fn say(&mut self, text: &str) {
        let line = format!("{}  {text}", show_time(now()));
        self.show(&line);
        if let Some(log) = &mut self.log {
            let _ = writeln!(log, "{}", harmless(&line));
        }
    }

    /// Asks the user for a line.
    pub fn ask(&self, question: &str) -> Result<Zeroizing<String>, String> {
        if !self.console {
            return Err("there is no console for a question. Start the program without --no-console".into());
        }
        self.show(question);
        match self.events.recv() {
            Ok(Event::Typed(line)) => Ok(line),
            _ => Err("no answer".into()),
        }
    }

    /// Asks for something that nobody else may see.
    pub fn ask_secretly(&self, question: &str) -> Result<Zeroizing<String>, String> {
        let _hidden = Hidden::begin();
        self.ask(question)
    }
}

/// The text without anything that a terminal takes for an order. Parts of some texts come from other computers.
fn harmless(text: &str) -> String {
    text.chars().filter(|c| *c == '\n' || !c.is_control()).collect()
}

/// As long as this exists, the terminal does not show what the user types.
pub struct Hidden(bool);

impl Hidden {
    pub fn begin() -> Self {
        Self(std::io::stdin().is_terminal() && echo("-echo"))
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        if self.0 {
            echo("echo");
        }
    }
}

fn echo(setting: &str) -> bool {
    let mut command = Command::new("stty");
    command.arg(setting).stdout(Stdio::null()).stderr(Stdio::null());
    command.status().is_ok_and(|status| status.success())
}

/// The time by the clock of this computer, in seconds since 1970.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_else_controls_the_terminal() {
        assert_eq!(
            harmless("a\x1b[2Jb\r\nc\u{9b}1md\x07\x08 \u{e9}"),
            "a[2Jb\nc1md \u{e9}"
        );
    }
}
