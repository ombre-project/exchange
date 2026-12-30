// SPDX-License-Identifier: BSD-3-Clause
//! The journal on a real disk: what was saved stays saved, nobody else gets at it, and no other file is touched.

mod sim;
use sim::*;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use swap_engine::*;
use swap_keys::Role;

/// A new, empty folder in the build folder, which is on a real disk.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("journal-{name}"));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn open(path: &Path) -> Result<Engine, String> {
    let journal = Journal::open(path).map_err(|error| error.to_string())?;
    Engine::open(journal, PROFILE, limits(), START).map_err(|error| error.to_string())
}

/// Starts this test program again, for one test that needs a process of its own.
fn child(test: &str, journal: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env("CHILD_JOURNAL", journal);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    command
}

fn journal_of_child() -> PathBuf {
    std::env::var_os("CHILD_JOURNAL")
        .expect("the variable CHILD_JOURNAL")
        .into()
}

#[test]
fn a_whole_swap_with_files() {
    let folder = folder("swap");
    let paths = ["buyer", "seller"].map(|name| folder.join(name));
    let world = World::new();
    let mut buyer = Program::new(&world, Role::Buyer);
    let mut seller = Program::new(&world, Role::Seller);
    buyer.engine = Some(open(&paths[0]).unwrap());
    seller.engine = Some(open(&paths[1]).unwrap());
    let [seller_id, buyer_id] = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
    let mut pair = Pair {
        world,
        buyer,
        seller,
        asset: ETH,
        ids: [buyer_id, seller_id],
    };
    for minute in 0..100 {
        pair.run(minute * 60, minute * 60, |_, _| [true, true]);
        // Every minute, both programs end and start again from their files. Nothing else is left on the disk.
        (pair.buyer.engine, pair.seller.engine) = (None, None);
        let files = std::fs::read_dir(&folder)
            .unwrap()
            .map(|file| file.unwrap().file_name());
        assert_eq!(files.count(), 2);
        pair.buyer.engine = Some(open(&paths[0]).unwrap());
        pair.seller.engine = Some(open(&paths[1]).unwrap());
    }
    assert_eq!(pair.outcomes(), [Some(Outcome::Swapped); 2]);
    assert_eq!(pair.changes(), SWAPPED);
}

#[test]
fn a_copy_of_the_open_file_is_complete() {
    let folder = folder("copy");
    let (path, copy) = (folder.join("journal"), folder.join("copy"));
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    let mut buyer = Program::new(&world, Role::Buyer);
    seller.engine = Some(open(&path).unwrap());
    let [id, _] = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
    std::fs::copy(&path, &copy).unwrap();
    let copied = open(&copy).unwrap();
    let escrow = |engine: &Engine| engine.swap(id).unwrap().escrow();
    assert!(escrow(&copied).is_some());
    assert_eq!(escrow(&copied), escrow(seller.engine.as_ref().unwrap()));
}

#[test]
fn a_journal_can_be_made_again_from_its_entries() {
    let folder = folder("restore");
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    let mut buyer = Program::new(&world, Role::Buyer);
    let [id, _] = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
    let engine = seller.engine.as_ref().unwrap();
    let entries = engine.journal().entries(0).unwrap();
    assert!(entries.len() > 1);
    assert_eq!(engine.journal().entries(1).unwrap(), entries[1..]);
    assert!(engine.journal().entries(entries.len()).unwrap().is_empty());

    let path = folder.join("journal");
    let copy = Journal::restore(&path, &entries).unwrap();
    assert_eq!(copy.entries(0).unwrap(), entries);
    assert_eq!(copy.last_time(), engine.journal().last_time());
    assert_eq!(copy.last_time(), Ok(Some(START)));
    drop(copy);
    let escrow = |engine: &Engine| engine.swap(id).unwrap().escrow();
    assert_eq!(escrow(&open(&path).unwrap()), escrow(engine));

    // Nothing is added to another journal, and nothing is made of entries that cannot be read.
    let error = Journal::restore(&path, &entries).err().unwrap().to_string();
    assert!(error.contains("there is a journal already"), "{error}");
    let other = folder.join("other");
    let short = vec![entries[0][..entries[0].len() - 1].to_vec()];
    let error = Journal::restore(&other, &short).err().unwrap().to_string();
    assert!(error.contains("cannot be read"), "{error}");
    let empty = Journal::restore(&other, &[]).unwrap();
    assert_eq!((empty.last_time(), empty.entries(0)), (Ok(None), Ok(vec![])));
}

#[cfg(unix)]
#[test]
fn only_the_user_can_read_the_journal() {
    use std::os::unix::fs::PermissionsExt;
    let path = folder("private").join("journal");
    let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    drop(open(&path).unwrap());
    assert_eq!(mode(), 0o600);
    // An older file that everybody can read is closed, too.
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o644)).unwrap();
    drop(open(&path).unwrap());
    assert_eq!(mode(), 0o600);
}

#[test]
fn only_one_program_uses_a_journal() {
    let path = folder("lock").join("journal");
    let engine = open(&path).unwrap();
    let locked = "database is locked";
    let second = open(&path).err().unwrap();
    assert!(second.contains(locked), "{second}");
    let output = child("a_child_opens_the_journal", &path).output().unwrap();
    let answer = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(answer.contains(locked), "{answer}");
    // When the first program has ended, the next one can use it.
    drop(engine);
    let output = child("a_child_opens_the_journal", &path).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("opened"));
}

#[test]
#[ignore = "only a part of the test above"]
fn a_child_opens_the_journal() {
    let path = journal_of_child();
    println!("{}", open(&path).err().unwrap_or("opened".into()));
}

/// Kills a program with SIGKILL while it writes, again and again. Whatever it has reported as saved must be there.
#[test]
fn what_was_saved_survives_a_kill() {
    let path = folder("kill").join("journal");
    let mut reported = 0;
    for round in 0..12 {
        let mut writer = child("a_child_writes_until_it_is_killed", &path).spawn().unwrap();
        let mut lines = BufReader::new(writer.stdout.take().unwrap()).lines();
        // Each round ends at another point: after some lines, and a little later than that.
        for _ in 0..5 + round {
            let line = loop {
                let line = lines
                    .next()
                    .expect("the child goes on until it is killed")
                    .unwrap();
                if let Some(number) = line.strip_prefix("saved ") {
                    break number.parse::<u32>().unwrap();
                }
            };
            reported = line;
        }
        std::thread::sleep(std::time::Duration::from_micros(700 * round));
        writer.kill().unwrap();
        writer.wait().unwrap();
        for line in lines.map_while(Result::ok) {
            if let Some(number) = line.strip_prefix("saved ") {
                reported = number.parse().unwrap();
            }
        }
        let engine = open(&path).unwrap();
        for id in 1..=reported {
            let record = engine
                .swap(SwapId(id))
                .unwrap_or_else(|| panic!("swap {id} is missing"));
            assert_eq!(
                record.outcome(),
                Some(Outcome::NothingPaid),
                "the last entry of swap {id}"
            );
            assert!(record.escrow().is_some(), "the first entries of swap {id}");
        }
    }
    assert!(reported > 60, "only {reported} swaps");
}

#[test]
#[ignore = "only a part of the test above"]
fn a_child_writes_until_it_is_killed() {
    let path = journal_of_child();
    let mut engine = Some(open(&path).unwrap());
    let begin = std::time::Instant::now();
    while begin.elapsed().as_secs() < 60 {
        let world = World::new();
        let mut buyer = Program::new(&world, Role::Buyer);
        let mut seller = Program::new(&world, Role::Seller);
        // What the last program has left behind is not finished, and this one goes on with other swaps.
        for id in engine.as_ref().unwrap().unfinished() {
            engine.as_mut().unwrap().cancel(id, START).unwrap();
        }
        seller.engine = engine.take();
        let [id, _] = talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
        seller.with(|e, c| e.cancel(id, c.clock)).unwrap();
        println!("saved {}", id.0);
        engine = seller.engine.take();
    }
}

#[test]
fn other_files_are_not_touched() {
    let folder = folder("foreign");
    let text = folder.join("text");
    std::fs::write(&text, "This is my diary, and no database.\n".repeat(50)).unwrap();
    let database = folder.join("database");
    let foreign = rusqlite::Connection::open(&database).unwrap();
    foreign
        .execute_batch("CREATE TABLE mine (x); INSERT INTO mine VALUES (1)")
        .unwrap();
    drop(foreign);
    let newer = folder.join("newer");
    drop(open(&newer).unwrap());
    rusqlite::Connection::open(&newer)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();

    for (path, expected) in [
        (text, "not a database"),
        (database, "the file is something else"),
        (newer, "another version of the program made it"),
        (folder.join("missing").join("journal"), "No such file"),
    ] {
        let before = std::fs::read(&path).ok();
        let error = open(&path).err().unwrap();
        assert!(error.contains(expected), "{error}");
        assert_eq!(std::fs::read(&path).ok(), before);
    }
}

#[test]
fn a_damaged_journal_is_noticed() {
    let folder = folder("damaged");
    let (path, copy) = (folder.join("journal"), folder.join("copy"));
    let world = World::new();
    let mut seller = Program::new(&world, Role::Seller);
    let mut buyer = Program::new(&world, Role::Buyer);
    seller.engine = Some(open(&path).unwrap());
    talk(&mut seller, &mut buyer, Role::Buyer, trade(ETH));
    seller.engine = None;
    let good = std::fs::read(&path).unwrap();
    // Cut off, and with a page of zeros in the middle
    let page = 4096;
    let mut zeros = good.clone();
    zeros[page..2 * page].fill(0);
    for (case, bad) in [good[..good.len() - page].to_vec(), zeros]
        .into_iter()
        .enumerate()
    {
        std::fs::write(&copy, bad).unwrap();
        let _ = std::fs::remove_file(folder.join("copy-journal"));
        assert!(open(&copy).is_err(), "case {case}");
    }
}
