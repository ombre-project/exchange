// SPDX-License-Identifier: BSD-3-Clause
//! The program while it runs. It goes on with all swaps, answers other people, and does what the user types.
//!
//! All of this happens in one thread, one thing after the other. Other threads only wait for what the user types and
//! for what others send. Whatever the engine saves is in the backup, too, before anything else happens.

mod user;

use crate::backup::{Backup, Failure};
use crate::command::{Command, From, HELP};
use crate::files;
use crate::offer::{self, Offer};
use crate::peer::{self, Address, Answers, Line, News};
use crate::settings::Settings;
use crate::terminal::{Event, Hidden, Terminal, now};
use crate::text::{show_address, show_amount, show_deadline, show_omb, show_time};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swap_engine::message::{Body, Message};
use swap_engine::*;
use swap_keys::{EvmAddress, Role, Word, account_key};
use swap_nodes::{CREATE2_PROXY, EvmNodes, OmbreNodes};
use zeroize::Zeroizing;

const ETH: EvmAddress = [0; 20];
/// The user reads about the same problem again after so many seconds.
const REMINDER: u64 = 3600;
/// So many things can happen in one swap before the others get their turn.
const AT_ONCE: usize = 100;

/// Everything that the program has when it is ready to run.
pub struct Parts {
    pub terminal: Terminal,
    pub folder: PathBuf,
    pub settings: Settings,
    pub profile: ChainProfile,
    pub engine: Engine,
    pub evm: EvmNodes,
    pub ombre: OmbreNodes,
    pub backup: Option<Backup>,
    /// The accounts on the EVM chains, beginning with account 1. That one also pays on Ethereum.
    pub accounts: Vec<EvmAddress>,
    pub password: Zeroizing<String>,
    /// The wallet can have no OMB before this block.
    pub height: u64,
}

pub struct Program {
    parts: Parts,
    /// The offers, as everybody gets them who connects.
    greeting: Arc<Mutex<Vec<u8>>>,
    connections: BTreeMap<Line, Connection>,
    /// The last thing that the user has read about each swap.
    told: BTreeMap<SwapId, String>,
    /// What else the user has read, and when.
    problems: BTreeMap<String, u64>,
    /// Why there is no backup now.
    backup_problem: Option<String>,
    /// The offers that the user has seen last, and where.
    found: Option<(Address, Vec<Offer>)>,
    question: Option<Question>,
    /// Something is to do at once.
    hurry: bool,
}

/// What the program does if the next line that the user types is `yes`.
enum Question {
    /// Take this offer.
    Take(Address, Offer, Trade),
    /// Send the payment of a swap to another address.
    Payout(SwapId, EvmAddress),
    /// Send something away.
    Errand(Errand),
    /// Send this much OMB away, or all of it.
    Omb(Option<u64>, String),
    /// Show the secrets. The next line must be the password then.
    Keys(Hidden),
}

/// A connection to somebody else.
struct Connection {
    answers: Answers,
    /// Whether the other side has called this one.
    incoming: bool,
    /// The account that a swap would use.
    account: Option<EvmAddress>,
    stage: Stage,
}

enum Stage {
    /// The other side has got the offers of the user, and did not say anything yet.
    Greeted,
    /// The user wants to see the offers there.
    Asking(Address),
    /// The user wants to take this offer. The first message is ready.
    Taking(Offer, Box<Talk>, Vec<u8>),
    /// The two programs agree on a swap.
    Talking(Box<Talk>),
}

/// Why something ends.
enum Stop {
    /// Only this does not work.
    Request(String),
    /// Nothing works any more until the user has put something right.
    Program(String),
}

impl<T: Into<String>> core::convert::From<T> for Stop {
    fn from(why: T) -> Self {
        Self::Request(why.into())
    }
}

impl Program {
    pub fn new(parts: Parts) -> Self {
        Self {
            parts,
            greeting: Arc::default(),
            connections: BTreeMap::new(),
            told: BTreeMap::new(),
            problems: BTreeMap::new(),
            backup_problem: None,
            found: None,
            question: None,
            hurry: false,
        }
    }

    /// Runs until the user wants to end the program, or until something is wrong that only the user can put right.
    pub fn run(mut self) -> Result<(), String> {
        match self.go_on_until_the_end() {
            Err(Stop::Program(why)) => Err(why),
            _ => {
                self.say_what_is_open();
                Ok(())
            }
        }
    }

    fn go_on_until_the_end(&mut self) -> Result<(), Stop> {
        self.go_on()?;
        if !self.parts.settings.offers.is_empty() {
            let (port, tell) = (self.parts.settings.listen, self.reporter());
            // The swaps go on all the same.
            if let Err(why) = peer::listen(port, self.greeting.clone(), tell) {
                self.say(&format!("Nobody can see your offers: {why}"));
            }
        }
        if self.parts.terminal.has_console() {
            self.status();
            self.show("Type help to see what you can do.");
        }
        let pause = Duration::from_secs(self.parts.settings.pause);
        let mut next = Instant::now() + pause;
        loop {
            // Whatever others send, the swaps go on in time.
            if self.hurry || Instant::now() >= next {
                self.hurry = false;
                self.go_on()?;
                next = Instant::now() + pause;
            }
            let patience = next.saturating_duration_since(Instant::now());
            let goes_on = match self.parts.terminal.next(patience) {
                None => Ok(true),
                Some(Event::Typed(line)) => self.typed(&line),
                Some(Event::Peer(line, news)) => self.hear(line, news).map(|()| true),
                Some(Event::End) => Ok(false),
            };
            match goes_on {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(Stop::Request(why)) => self.show(&format!("This does not work: {why}.")),
                Err(stop) => return Err(stop),
            }
        }
    }

    fn reporter(&self) -> impl Fn(Line, News) -> bool + Clone + Send + 'static {
        let events = self.parts.terminal.sender();
        move |line, news| events.send(Event::Peer(line, news)).is_ok()
    }

    /// Writes something for the user that has just happened.
    fn say(&mut self, text: &str) {
        self.parts.terminal.say(text);
    }

    /// The same, unless the user has read it a short time ago. Numbers make no difference.
    fn say_sometimes(&mut self, text: &str) {
        let (key, now) = (text.replace(|c: char| c.is_ascii_digit(), ""), now());
        self.problems
            .retain(|_, time| now.saturating_sub(*time) < REMINDER);
        if let Entry::Vacant(place) = self.problems.entry(key) {
            place.insert(now);
            self.say(text);
        }
    }

    /// Writes an answer to the user.
    fn show(&self, text: &str) {
        self.parts.terminal.show(text);
    }

    // ------------------------------------------------------------------------------------------ The swaps

    /// Lets the engine do something. What it saves is in the backup before anything else happens.
    fn with<T>(&mut self, call: impl FnOnce(&mut Engine, &mut Chains<'_>) -> T) -> Result<T, Stop> {
        let mut chains = Chains {
            evm: &mut self.parts.evm,
            ombre: &mut self.parts.ombre,
            clock: now(),
        };
        let result = call(&mut self.parts.engine, &mut chains);
        self.copy()?;
        for problem in self.problems_of_nodes() {
            self.say_sometimes(&problem);
        }
        Ok(result)
    }

    /// What did not work at the last look at the nodes, even if there was an answer without it.
    fn problems_of_nodes(&self) -> Vec<String> {
        let ombre = self.parts.ombre.problem().map(ToOwned::to_owned);
        self.parts.evm.problems().iter().cloned().chain(ombre).collect()
    }

    /// Brings the backup up to date. Without one, a swap in which something is paid goes on all the same, because
    /// stopping it would be worse. Only an old journal must not go on.
    fn copy(&mut self) -> Result<(), Stop> {
        let Some(backup) = &mut self.parts.backup else {
            return Ok(());
        };
        let result = backup.follow(self.parts.engine.journal());
        let path = backup.path().to_owned();
        match result {
            Ok(false) => {}
            Ok(true) => {
                self.backup_problem = None;
                self.greet();
                self.say(&format!("There is a backup now: {}", path.display()));
                if files::on_same_disk(&path, &self.parts.folder) {
                    self.say(
                        "It is on the same disk as everything else. If that disk breaks, both are gone.",
                    );
                }
            }
            Err(old @ Failure::OldJournal(_)) => return Err(Stop::Program(old.to_string())),
            Err(Failure::NotNow(why)) => {
                if self.backup_problem.is_none() {
                    self.say(&format!(
                        "There is no backup now, so no new swap can begin: {why}"
                    ));
                }
                self.backup_problem = Some(why);
            }
        }
        Ok(())
    }

    /// Whether the backup works, if the user wants one.
    fn is_safe(&self) -> bool {
        self.parts.backup.as_ref().is_none_or(Backup::works)
    }

    /// Does everything that can be done now, for all swaps and errands.
    fn go_on(&mut self) -> Result<(), Stop> {
        self.copy()?;
        for id in self.parts.engine.unfinished() {
            if !self.is_safe() && self.parts.engine.swap(id).is_some() {
                let cancelled = self.with(|engine, chains| engine.cancel(id, chains.clock))?;
                if cancelled.is_ok() {
                    self.say(&format!(
                        "{} ends without any payment, because there is no backup",
                        self.name(id)
                    ));
                    continue;
                }
            }
            for _ in 0..AT_ONCE {
                if !self.step(id)? {
                    break;
                }
            }
        }
        self.greet();
        Ok(())
    }

    /// Does one thing for a swap or errand. Gives true if more can follow at once.
    fn step(&mut self, id: SwapId) -> Result<bool, Stop> {
        let (known, was_open) = (self.facts(id), self.at_stake(id).is_some());
        let step = self.with(|engine, chains| engine.step(id, chains))?;
        let name = self.name(id);
        if let Some(text) = self.at_stake(id).filter(|_| !was_open) {
            self.say(&format!("{name}: the escrow is open. {text}"));
        }
        for fact in self.facts(id).into_iter().filter(|fact| !known.contains(fact)) {
            self.say(&format!("{name}: {fact}"));
        }
        let text = match step {
            Ok(Step::Moved) => return Ok(true),
            Ok(Step::Waiting(what)) => self.explain_waiting(id, what),
            Ok(Step::NoAnswer(error)) => error.to_string(),
            Ok(Step::Finished(_) | Step::ErrandDone { .. }) => self.end_of(id),
            Err(error @ EngineError::Journal(_)) => return Err(Stop::Program(error.to_string())),
            Err(error) => error.to_string(),
        };
        if self.told.get(&id) != Some(&text) {
            self.say(&format!("{name}: {text}"));
            self.told.insert(id, text);
        }
        Ok(false)
    }

    /// The accounts that nothing uses, with their numbers.
    fn free_accounts(&self) -> Vec<(usize, EvmAddress)> {
        let promised = |account| self.connections.values().any(|one| one.account == Some(account));
        let free = |account| !self.parts.engine.uses(&account) && !promised(account);
        let accounts = (1..).zip(self.parts.accounts.iter().copied());
        let accounts = accounts.take(self.parts.settings.limits.swaps);
        accounts.filter(|(_, account)| free(*account)).collect()
    }

    /// Begins a talk with the first free account that can do it.
    fn with_free_account<T>(
        &mut self,
        call: impl Fn(&Engine, EvmAddress, &mut Chains<'_>) -> Result<T, Refusal>,
    ) -> Result<(EvmAddress, T), Stop> {
        if !self.is_safe() {
            return Err("there is no backup now, so no new swap can begin".into());
        }
        let mut problems = Vec::new();
        for (number, account) in self.free_accounts() {
            match self.with(|engine, chains| call(engine, account, chains))? {
                Ok(result) => return Ok((account, result)),
                Err(Refusal::NotPrepared(what)) => {
                    problems.push(match what.to_string().strip_prefix("because ") {
                        Some(why) => format!("{why} (account {number}). See status"),
                        None => format!("the program has to wait {what}"),
                    })
                }
                Err(error) => problems.push(error.to_string()),
            }
        }
        Err(problems
            .into_iter()
            .next()
            .unwrap_or("all accounts are in use".into())
            .into())
    }

    /// Keeps the list of offers up to date. If no swap can begin now, it is empty.
    fn greet(&mut self) {
        let (engine, settings) = (&self.parts.engine, &self.parts.settings);
        let going_on = engine
            .unfinished()
            .into_iter()
            .filter(|id| engine.swap(*id).is_some());
        let possible =
            self.is_safe() && going_on.count() < settings.limits.swaps && !self.free_accounts().is_empty();
        let offers = if possible { &settings.offers[..] } else { &[] };
        if let Ok(mut greeting) = self.greeting.lock() {
            *greeting = offer::encode(offers, &self.parts.profile);
        }
    }

    // ------------------------------------------------------------------------------------------ Other people

    /// Calls somebody.
    fn call(&mut self, address: &Address, account: Option<EvmAddress>, stage: Stage) {
        let (line, answers) = peer::call(address, self.parts.settings.tor, self.reporter());
        let connection = Connection {
            answers,
            incoming: false,
            account,
            stage,
        };
        self.connections.insert(line, connection);
        self.show("Connecting ...");
    }

    /// Handles the news of a connection.
    fn hear(&mut self, line: Line, news: News) -> Result<(), Stop> {
        if let News::New(answers) = news {
            let connection = Connection {
                answers,
                incoming: true,
                account: None,
                stage: Stage::Greeted,
            };
            self.connections.insert(line, connection);
            return Ok(());
        }
        // Without this, nobody waits for these news any more.
        let Some(connection) = self.connections.remove(&line) else {
            return Ok(());
        };
        let incoming = connection.incoming;
        let result = match news {
            News::Message(message) => self.answer(connection, &message),
            News::Gone(why) => self.lose(connection, &why).map(|()| None),
            News::New(_) => Ok(None),
        };
        let result = result.map(|connection| {
            if let Some(connection) = connection {
                self.connections.insert(line, connection);
            }
        });
        // Whoever reads what has happened can rely on the list of offers.
        self.greet();
        match result {
            // Others can call as often as they like.
            Err(Stop::Request(why)) if incoming => {
                self.say_sometimes(&format!("Somebody has called, but nothing came of it: {why}."))
            }
            Err(Stop::Request(why)) => self.say(&format!(
                "This did not work, and nobody has paid anything: {why}."
            )),
            Err(stop) => return Err(stop),
            Ok(()) => {}
        }
        Ok(())
    }

    /// The connection is gone before it was over.
    fn lose(&mut self, connection: Connection, why: &str) -> Result<(), Stop> {
        if let Stage::Talking(talk) = connection.stage {
            // Any other error only says that the swap is over already, for example because the user has cancelled it.
            if let Err(error @ EngineError::Journal(_)) =
                self.with(|engine, chains| engine.hang_up(*talk, chains.clock))?
            {
                return Err(Stop::Program(error.to_string()));
            }
        } else if connection.incoming {
            return Ok(()); // somebody who only wanted to see the offers
        }
        Err(why.into())
    }

    /// Answers a message. `None`: the connection is not needed any more.
    fn answer(&mut self, connection: Connection, message: &[u8]) -> Result<Option<Connection>, Stop> {
        let Connection {
            answers,
            incoming,
            account,
            stage,
        } = connection;
        let profile = self.parts.profile;
        let (account, mut talk) = match stage {
            Stage::Asking(address) => {
                let offers = offer::decode(message, &profile)?;
                self.show_offers(&offers);
                self.found = Some((address, offers));
                return Ok(None);
            }
            Stage::Taking(offer, talk, first) => {
                if !offer::decode(message, &profile)?.contains(&offer) {
                    return Err("this offer is not there any more".into());
                }
                let _ = answers.send(vec![first]);
                return Ok(Some(Connection {
                    answers,
                    incoming,
                    account,
                    stage: Stage::Talking(talk),
                }));
            }
            Stage::Greeted => {
                let message = Message::decode(message).ok_or("this was no answer to an offer")?;
                let Body::Take { trade, role, .. } = message.body else {
                    return Err("this was no answer to an offer".into());
                };
                let mut offers = self.parts.settings.offers.iter();
                if !offers.any(|offer| offer.allows(role, &trade, &profile)) {
                    return Err("you do not offer what they want".into());
                }
                let role = offer::other(role);
                let offered = self.with_free_account(|engine, account, chains| {
                    engine.offer(role, account, trade.clone(), chains)
                });
                let (account, talk) = offered.map_err(|stop| match stop {
                    Stop::Request(why) => {
                        format!("they want you to {}, but {why}", self.describe(role, &trade)).into()
                    }
                    stop => stop,
                })?;
                (Some(account), Box::new(talk))
            }
            Stage::Talking(talk) => (account, talk),
        };
        let reply = self.with(|engine, chains| engine.receive(&mut talk, message, chains))?;
        let reply = reply.map_err(|refusal| refusal.to_string())?;
        // The journal and its backup have everything that is in these messages. If the other side is gone already, the
        // connection says so.
        let _ = answers.send(reply.messages);
        if let Some(id) = reply.swap {
            self.say(&format!("{} has begun: you {}", self.name(id), self.what(id)));
            self.hurry = true;
            return Ok(None);
        }
        Ok(Some(Connection {
            answers,
            incoming,
            account,
            stage: Stage::Talking(talk),
        }))
    }
}
