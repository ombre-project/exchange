// SPDX-License-Identifier: BSD-3-Clause
//! A copy of the journal on another disk. Together with the 25 words of the user's Ombre wallet, it is everything that
//! somebody needs to go on with all swaps on another computer.
//!
//! The file begins with one line of text. It names the block from which on the wallet can have OMB, because whoever
//! restores the wallet has to know that first. Then comes one record for each entry of the journal: the length of the
//! rest in 4 bytes, 12 random bytes, and the entry, encrypted with ChaCha20-Poly1305. The key follows from the wallet.
//! The first line and the number of the record are part of the check. So nobody can change, move or leave out a record
//! without being noticed. Only the last ones can be missing.

use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use core::fmt;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use swap_engine::Journal;
use swap_keys::Word;
use zeroize::Zeroizing;

const TITLE: &str = "Ombre Exchange backup 1, from block ";

/// Why there is no backup now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The file cannot be read or written. It may work later.
    NotNow(String),
    /// The file knows more than the journal, or something else. So the journal is an old copy, and going on with it
    /// could cost money.
    OldJournal(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotNow(why) => f.write_str(why),
            Self::OldJournal(path) => write!(
                f,
                "{path} knows more than this program. So the folder of this program is an old copy, and the swaps may \
                 be further than it knows. Do not go on with it. Restore this backup into a new folder instead"
            ),
        }
    }
}

/// The backup of one journal.
pub struct Backup {
    path: PathBuf,
    key: Zeroizing<Word>,
    /// The wallet can have no OMB before this block.
    height: u64,
    /// What is in the file, if it works.
    known: Option<Known>,
}

struct Known {
    /// The first line.
    head: String,
    /// Up to where the file is good.
    length: u64,
    /// How many entries it has.
    entries: usize,
}

/// What a file contains.
struct Contents {
    known: Known,
    entries: Vec<Vec<u8>>,
}

fn cipher(key: &Word) -> Result<LessSafeKey, String> {
    let key = UnboundKey::new(&CHACHA20_POLY1305, key).map_err(|_| "the key does not work")?;
    Ok(LessSafeKey::new(key))
}

/// The bytes that are checked, but not encrypted.
fn bound(head: &str, number: usize) -> Aad<Vec<u8>> {
    Aad::from([head.as_bytes(), &(number as u64).to_be_bytes()].concat())
}

/// The first line of a backup, and the number of the block in it.
fn head(bytes: &[u8]) -> Result<(&str, u64), String> {
    let end = bytes.iter().take(100).position(|byte| *byte == b'\n');
    let head = end
        .and_then(|end| str::from_utf8(&bytes[..=end]).ok())
        .unwrap_or_default();
    let height = head
        .strip_prefix(TITLE)
        .and_then(|rest| rest.trim_end().parse().ok());
    Ok((head, height.ok_or("this is no backup of Ombre Exchange")?))
}

/// The block from which on the wallet can have OMB. Everybody can read this part of a backup.
pub fn height(bytes: &[u8]) -> Result<u64, String> {
    Ok(head(bytes)?.1)
}

/// All entries in a backup.
pub fn entries(bytes: &[u8], key: &Word) -> Result<Vec<Vec<u8>>, String> {
    Ok(read(bytes, key)?.entries)
}

fn read(bytes: &[u8], key: &Word) -> Result<Contents, String> {
    let (head, _) = head(bytes)?;
    let key = cipher(key)?;
    let (mut entries, mut length) = (Vec::new(), head.len());
    while let Some((size, rest)) = bytes[length..].split_first_chunk() {
        let size = u32::from_be_bytes(*size) as usize;
        // After a power cut, the last record can be there only in part. The next one takes its place.
        let Some((record, _)) = rest.split_at_checked(size) else {
            break;
        };
        let wrong = || {
            format!(
                "entry {} is damaged, or it belongs to other words",
                entries.len() + 1
            )
        };
        let (nonce, sealed) = record.split_first_chunk::<NONCE_LEN>().ok_or_else(wrong)?;
        let (nonce, mut sealed) = (Nonce::assume_unique_for_key(*nonce), sealed.to_vec());
        let entry = key.open_in_place(nonce, bound(head, entries.len()), &mut sealed);
        let entry = entry.map_err(|_| wrong())?.to_vec();
        entries.push(entry);
        length += 4 + size;
    }
    let known = Known {
        head: head.into(),
        length: length as u64,
        entries: entries.len(),
    };
    Ok(Contents { known, entries })
}

impl Backup {
    /// The backup in this file. If there is none, the first [`Backup::follow`] makes it.
    pub fn new(path: PathBuf, key: Zeroizing<Word>, height: u64) -> Self {
        Self {
            path,
            key,
            height,
            known: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether everything was in the file at the last look.
    pub fn works(&self) -> bool {
        self.known.is_some()
    }

    /// Adds what the journal has and the file does not. When this returns, it is on the other disk. Gives true if the
    /// file was opened anew, because this is the first call, or because the file was gone or somebody has changed it.
    pub fn follow(&mut self, journal: &Journal) -> Result<bool, Failure> {
        let failed = |path: &Path, error: String| Failure::NotNow(format!("{}: {error}", path.display()));
        let length = std::fs::metadata(&self.path).map(|file| file.len()).ok();
        // After any failure, the next call begins anew. The disk could be another one then.
        let known = self.known.take().filter(|known| Some(known.length) == length);
        let (known, new) = match known {
            Some(known) => (known, false),
            None => (self.open(journal)?, true),
        };
        let known = self.add(known, journal);
        self.known = Some(known.map_err(|error| failed(&self.path, error))?);
        Ok(new)
    }

    /// Reads the file, or makes a new one.
    fn open(&self, journal: &Journal) -> Result<Known, Failure> {
        let failed = |error: String| Failure::NotNow(format!("{}: {error}", self.path.display()));
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let head = format!("{TITLE}{}\n", self.height).into_bytes();
                let written = crate::files::write_private(&self.path, &head);
                written.map_err(|error| failed(error.to_string()))?;
                head
            }
            Err(error) => return Err(failed(error.to_string())),
        };
        let contents = read(&bytes, &self.key).map_err(failed)?;
        let entries = journal.entries(0).map_err(|error| failed(error.to_string()))?;
        if !entries.starts_with(&contents.entries) {
            return Err(Failure::OldJournal(self.path.display().to_string()));
        }
        let known = contents.known;
        if known.length < bytes.len() as u64 {
            self.write(known.length, &[])
                .map_err(|error| failed(error.to_string()))?;
        }
        Ok(known)
    }

    fn add(&self, mut known: Known, journal: &Journal) -> Result<Known, String> {
        let (key, new) = (cipher(&self.key)?, journal.entries(known.entries));
        let mut records = Vec::new();
        for mut entry in new.map_err(|error| error.to_string())? {
            let mut nonce = [0; NONCE_LEN];
            getrandom::fill(&mut nonce).map_err(|error| error.to_string())?;
            let (once, bound) = (
                Nonce::assume_unique_for_key(nonce),
                bound(&known.head, known.entries),
            );
            let sealed = key.seal_in_place_append_tag(once, bound, &mut entry);
            sealed.map_err(|_| "an entry cannot be encrypted")?;
            let size = u32::try_from(NONCE_LEN + entry.len()).map_err(|error| error.to_string())?;
            records.extend([&size.to_be_bytes()[..], &nonce, &entry].concat());
            known.entries += 1;
        }
        if !records.is_empty() {
            self.write(known.length, &records)
                .map_err(|error| error.to_string())?;
            known.length += records.len() as u64;
        }
        Ok(known)
    }

    /// Writes this after the last good record. The file is not kept open, so the disk can be taken out in between.
    fn write(&self, end: u64, records: &[u8]) -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).open(&self.path)?;
        file.set_len(end)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(records)?;
        file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Word = [7; 32];

    /// A folder for one test. It is gone afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("ombre-exchange-{name}-{}", std::process::id()));
            crate::files::private_folder(&folder).unwrap();
            Self(folder)
        }

        /// A journal with the first `count` entries of the same history.
        fn journal(&self, count: u8) -> Journal {
            self.journal_of(&history(count))
        }

        fn journal_of(&self, entries: &[Vec<u8>]) -> Journal {
            let path = self.0.join("journal");
            let _ = std::fs::remove_file(&path);
            Journal::restore(&path, entries).unwrap()
        }

        fn backup(&self) -> Backup {
            Backup::new(self.0.join("backup"), KEY.into(), 1234)
        }

        fn bytes(&self) -> Vec<u8> {
            std::fs::read(self.0.join("backup")).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Entries of a journal, as `Journal::entries` gives them: swap, time, kind and content.
    fn history(count: u8) -> Vec<Vec<u8>> {
        let entry = |n: u8| {
            let content = vec![n; usize::from(n) * 100];
            let length = |bytes: &[u8]| (bytes.len() as u64).to_be_bytes();
            [
                &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, n][..],
                &length(b"kind"),
                b"kind",
                &length(&content),
                &content,
            ]
            .concat()
        };
        (0..count).map(entry).collect()
    }

    #[test]
    fn everything_comes_back() {
        let folder = Folder::new("comes-back");
        let mut backup = folder.backup();
        assert!(!backup.works());
        for count in [0, 1, 1, 4, 9] {
            assert_eq!(
                backup.follow(&folder.journal(count)),
                Ok(count == 0),
                "new only at first"
            );
            assert!(backup.works());
            let bytes = folder.bytes();
            assert_eq!(entries(&bytes, &KEY), Ok(history(count)));
            assert_eq!(height(&bytes), Ok(1234));
            let text = String::from_utf8_lossy(&bytes);
            assert!(text.starts_with("Ombre Exchange backup 1, from block 1234\n") && !text.contains("kind"));
        }
        // After a restart, it goes on in the same file. The first line stays, whatever the program thinks now.
        let mut backup = Backup::new(folder.0.join("backup"), KEY.into(), 99);
        assert_eq!(backup.follow(&folder.journal(10)), Ok(true));
        assert_eq!(entries(&folder.bytes(), &KEY), Ok(history(10)));
        assert_eq!(height(&folder.bytes()), Ok(1234));
    }

    #[test]
    fn an_old_journal_must_not_go_on() {
        let folder = Folder::new("old-journal");
        folder.backup().follow(&folder.journal(3)).unwrap();
        let before = folder.bytes();
        let mut other_history = history(3);
        other_history[1][11] ^= 1;
        for journal in [&history(2)[..], &[], &other_history, &history(3)[1..]] {
            let result = folder.backup().follow(&folder.journal_of(journal));
            assert!(matches!(result, Err(Failure::OldJournal(_))), "{result:?}");
            assert_eq!(folder.bytes(), before);
        }
        // Two programs with the same swaps: as soon as one of them has written something, the other one stops.
        let (mut one, mut other) = (folder.backup(), folder.backup());
        let journal = folder.journal(3);
        assert_eq!(
            (one.follow(&journal), other.follow(&journal)),
            (Ok(true), Ok(true))
        );
        drop(journal);
        one.follow(&folder.journal(4)).unwrap();
        assert!(matches!(
            other.follow(&folder.journal(3)),
            Err(Failure::OldJournal(_))
        ));
    }

    #[test]
    fn a_power_cut_in_the_middle_is_repaired() {
        let folder = Folder::new("power-cut");
        folder.backup().follow(&folder.journal(3)).unwrap();
        let before = folder.bytes().len();
        folder.backup().follow(&folder.journal(4)).unwrap();
        let whole = folder.bytes();
        for length in before..whole.len() {
            assert_eq!(entries(&whole[..length], &KEY), Ok(history(3)), "{length}");
            if length % 50 == 0 || length < before + 20 {
                for count in [3, 5] {
                    std::fs::write(folder.0.join("backup"), &whole[..length]).unwrap();
                    let mut backup = folder.backup();
                    assert_eq!(backup.follow(&folder.journal(count)), Ok(true));
                    assert_eq!(entries(&folder.bytes(), &KEY), Ok(history(count)));
                    assert_eq!(backup.follow(&folder.journal(count)), Ok(false));
                }
            }
        }
    }

    #[test]
    fn a_disk_can_be_away_for_some_time() {
        let folder = Folder::new("away");
        let place = folder.0.join("stick");
        let mut backup = Backup::new(place.join("backup"), KEY.into(), 5);
        let gone = |result| matches!(result, Err(Failure::NotNow(_)));
        assert!(gone(backup.follow(&folder.journal(2))) && !backup.works());
        crate::files::private_folder(&place).unwrap();
        assert_eq!(backup.follow(&folder.journal(2)), Ok(true));
        // It is taken out, although nothing is to be written.
        std::fs::rename(&place, folder.0.join("other place")).unwrap();
        assert!(gone(backup.follow(&folder.journal(2))) && !backup.works());
        assert!(gone(backup.follow(&folder.journal(3))));
        std::fs::rename(folder.0.join("other place"), &place).unwrap();
        assert_eq!(backup.follow(&folder.journal(4)), Ok(true));
        assert_eq!(
            entries(&std::fs::read(place.join("backup")).unwrap(), &KEY),
            Ok(history(4))
        );
        // Another, empty disk gets everything.
        std::fs::remove_file(place.join("backup")).unwrap();
        assert_eq!(backup.follow(&folder.journal(4)), Ok(true));
        assert_eq!(
            entries(&std::fs::read(place.join("backup")).unwrap(), &KEY),
            Ok(history(4))
        );
    }

    #[test]
    fn nobody_can_change_a_backup() {
        let folder = Folder::new("change");
        folder.backup().follow(&folder.journal(3)).unwrap();
        let good = folder.bytes();
        let head = good.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        for place in 0..good.len() {
            let mut bad = good.clone();
            bad[place] ^= 1;
            // With another length, the rest of the file can look like the part of an entry.
            match entries(&bad, &KEY) {
                Err(_) => {}
                Ok(found) => assert!(
                    place >= head && found.len() < 3 && history(3).starts_with(&found),
                    "{place}"
                ),
            }
        }
        // Records of the same backup in another order, or twice
        let sizes = history(3)
            .iter()
            .map(|entry| 4 + NONCE_LEN + entry.len() + 16)
            .collect::<Vec<_>>();
        let (first, second) = (head + sizes[0], head + sizes[0] + sizes[1]);
        assert_eq!(second + sizes[2], good.len());
        let swapped = [
            &good[..head],
            &good[first..second],
            &good[head..first],
            &good[second..],
        ]
        .concat();
        let missing = [&good[..head], &good[first..]].concat();
        let twice = [&good[..second], &good[first..]].concat();
        for bad in [swapped, missing, twice] {
            assert!(entries(&bad, &KEY).unwrap_err().contains("is damaged"));
        }
        // The backup of somebody else is no reason to write over it.
        let mut other = Backup::new(folder.0.join("backup"), [8; 32].into(), 1234);
        assert!(matches!(
            other.follow(&folder.journal(3)),
            Err(Failure::NotNow(_))
        ));
        assert_eq!(folder.bytes(), good);
        for bad in [
            &b""[..],
            b"x",
            b"Ombre Exchange backup 1, from block x\n",
            b"Ombre Exchange backup 2, from block 1\n",
        ] {
            assert!(entries(bad, &KEY).is_err() && height(bad).is_err());
            std::fs::write(folder.0.join("backup"), bad).unwrap();
            assert!(matches!(
                folder.backup().follow(&folder.journal(3)),
                Err(Failure::NotNow(_))
            ));
            assert_eq!(folder.bytes(), bad);
        }
    }
}
