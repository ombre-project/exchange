// SPDX-License-Identifier: BSD-3-Clause
//! The journal: one SQLite file with one line for every fact that must not be forgotten. Lines are only added, never
//! changed. When [`Journal::append`] returns, they are on the disk, and a power cut cannot undo them.
//!
//! The file holds the secrets of the swaps, so only the user may read it. While a program has it open, no other one
//! can use it.

use crate::codec::{BadBytes, Reader, Writer};
use crate::record::SwapId;
use core::fmt;
use rusqlite::{Connection, OpenFlags, params};
use std::path::Path;

/// Marks the file as a journal of this program ("OMBX").
const APPLICATION: i32 = 0x4f4d4258;
/// The version of the format below.
const FORMAT: i32 = 1;

/// The journal could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalError(String);

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the journal does not work: {}", self.0)
    }
}

impl std::error::Error for JournalError {}

impl From<rusqlite::Error> for JournalError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<std::io::Error> for JournalError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

/// One line of the journal.
pub(crate) struct Line {
    pub(crate) swap: SwapId,
    /// When it was written, by the clock of this computer.
    pub(crate) time: u64,
    pub(crate) kind: String,
    pub(crate) content: Vec<u8>,
}

/// The open journal.
pub struct Journal(Connection);

impl Journal {
    /// Opens the journal, or makes a new one.
    pub fn open(path: &Path) -> Result<Self, JournalError> {
        make_private(path)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(core::time::Duration::ZERO)?;
        // The rollback journal keeps every finished entry in the one file, so a copy of that file is complete.
        // EXTRA is the only setting with which SQLite promises that a power cut cannot undo the last entry then.
        // fullfsync does for macOS what the others do without it.
        for (setting, value) in [
            ("locking_mode", "exclusive"),
            ("journal_mode", "delete"),
            ("synchronous", "3"),
            ("fullfsync", "1"),
            ("trusted_schema", "0"),
        ] {
            db.pragma_update(None, setting, value)?;
            let got: rusqlite::types::Value = db.pragma_query_value(None, setting, |row| row.get(0))?;
            let as_set = match &got {
                rusqlite::types::Value::Text(text) => text == value,
                rusqlite::types::Value::Integer(number) => number.to_string() == value,
                _ => false,
            };
            if !as_set {
                return Err(JournalError(format!("{setting} is {got:?} instead of {value}")));
            }
        }
        Self::prepare(db)
    }

    /// A journal that is lost when it is dropped, for tests.
    pub fn in_memory() -> Result<Self, JournalError> {
        Self::prepare(Connection::open_in_memory()?)
    }

    /// Lets the disk be full very soon.
    #[cfg(test)]
    pub(crate) fn limit_size(&mut self) {
        self.0.pragma_update(None, "max_page_count", 20).unwrap();
    }

    /// Takes the lock on the file and checks what is in it.
    fn prepare(db: Connection) -> Result<Self, JournalError> {
        db.execute_batch("BEGIN EXCLUSIVE")?;
        let number = |name| db.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
        let tables: i32 = db.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        match (number("application_id")?, number("user_version")?, tables) {
            (0, 0, 0) => db.execute_batch(&format!(
                "PRAGMA application_id = {APPLICATION};
                 PRAGMA user_version = {FORMAT};
                 CREATE TABLE entry (
                     number INTEGER PRIMARY KEY AUTOINCREMENT,
                     swap INTEGER NOT NULL,
                     time INTEGER NOT NULL,
                     kind TEXT NOT NULL,
                     content BLOB NOT NULL
                 ) STRICT;"
            ))?,
            (APPLICATION, FORMAT, _) => {
                let result: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
                if result != "ok" {
                    return Err(JournalError(format!("the file is damaged: {result}")));
                }
            }
            (APPLICATION, _, _) => return Err(JournalError("another version of the program made it".into())),
            _ => return Err(JournalError("the file is something else".into())),
        }
        db.execute_batch("COMMIT")?;
        Ok(Self(db))
    }

    /// Adds lines. Either all of them are there afterwards, or none.
    pub(crate) fn append(&mut self, lines: &[Line]) -> Result<(), JournalError> {
        let transaction = self.0.transaction()?;
        for line in lines {
            let time = i64::try_from(line.time).map_err(|_| JournalError("a time out of range".into()))?;
            transaction.execute(
                "INSERT INTO entry (swap, time, kind, content) VALUES (?1, ?2, ?3, ?4)",
                params![line.swap.0, time, line.kind, line.content],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Reads all lines, in the order in which they were added.
    pub(crate) fn lines(&self) -> Result<Vec<Line>, JournalError> {
        self.lines_after(0)
    }

    /// Copies all entries except the first `known` ones. [`Journal::restore`] makes a journal of them again. They hold
    /// the secrets of the swaps.
    pub fn entries(&self, known: usize) -> Result<Vec<Vec<u8>>, JournalError> {
        let lines = self.lines_after(known)?.into_iter();
        let entries = lines.map(|line| {
            Writer::default()
                .u32(line.swap.0)
                .u64(line.time)
                .long(line.kind.as_bytes())
                .long(&line.content)
                .end()
        });
        Ok(entries.collect())
    }

    /// Makes a new journal of all entries of another one, in the same order.
    pub fn restore(path: &Path, entries: &[Vec<u8>]) -> Result<Self, JournalError> {
        let read = |entry: &Vec<u8>| {
            let mut r = Reader::new(entry);
            let (swap, time) = (SwapId(r.u32()?), r.u64()?);
            let (kind, content) = (r.long()?.to_vec(), r.long()?.to_vec());
            r.end()?;
            let kind = String::from_utf8(kind).map_err(|_| BadBytes)?;
            Ok(Line {
                swap,
                time,
                kind,
                content,
            })
        };
        let lines: Result<Vec<Line>, BadBytes> = entries.iter().map(read).collect();
        let lines = lines.map_err(|_| JournalError("a copied entry cannot be read".into()))?;
        let mut journal = Self::open(path)?;
        if !journal.lines()?.is_empty() {
            return Err(JournalError("there is a journal already".into()));
        }
        journal.append(&lines)?;
        Ok(journal)
    }

    /// When the newest entry was made, by the clock of the computer at that time.
    pub fn last_time(&self) -> Result<Option<u64>, JournalError> {
        Ok(self.lines()?.last().map(|line| line.time))
    }

    fn lines_after(&self, known: usize) -> Result<Vec<Line>, JournalError> {
        let known = i64::try_from(known).map_err(|_| JournalError("too many entries".into()))?;
        let mut query = self
            .0
            .prepare("SELECT swap, time, kind, content FROM entry ORDER BY number LIMIT -1 OFFSET ?1")?;
        let lines = query.query_map([known], |row| {
            let time: i64 = row.get(1)?;
            let time = u64::try_from(time).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, time))?;
            Ok(Line {
                swap: SwapId(row.get(0)?),
                time,
                kind: row.get(2)?,
                content: row.get(3)?,
            })
        })?;
        Ok(lines.collect::<Result<_, _>>()?)
    }
}

/// Makes sure that nobody else can read the file, before anything is in it. SQLite gives its temporary files the same
/// permissions.
fn make_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(_) => Ok(()),
        // An existing file must not be opened here: closing it again would take away the lock of another connection.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            #[cfg(unix)]
            std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test can cut the power. But for these settings, SQLite promises that the last entry survives it.
    #[test]
    fn the_settings_are_those_that_survive_a_power_cut() {
        let path = std::env::temp_dir().join(format!("ombre-exchange-journal-{}", std::process::id()));
        let journal = Journal::open(&path).unwrap();
        let text = |name| {
            let value = journal
                .0
                .pragma_query_value(None, name, |row| row.get::<_, String>(0));
            value.unwrap()
        };
        let number = |name| {
            let value = journal
                .0
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0));
            value.unwrap()
        };
        let modes = [text("journal_mode"), text("locking_mode")];
        let syncs = [number("synchronous"), number("fullfsync")];
        drop(journal);
        std::fs::remove_file(&path).unwrap();
        assert_eq!((modes, syncs), (["delete".into(), "exclusive".into()], [3, 1]));
    }
}
