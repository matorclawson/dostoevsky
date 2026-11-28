//! The journal as a store on disk: its locks, what a failed write leaves behind, and what a process killed at
//! each of its two points leaves in the file.

#![cfg(unix)]

use dostoevsky_core::entry::{Entry, Record};
use dostoevsky_core::journal::{encode_frame, mkdir_durable, open_journal, JournalError, FRAME_HEADER};
use dostoevsky_core::seam;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The points are one per process, and opening a journal passes through one of them (`dirsync`). So every test
/// here takes its turn, whether it arms a point or not.
static POINTS: Mutex<()> = Mutex::new(());

fn turn() -> std::sync::MutexGuard<'static, ()> {
    POINTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-journal-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn record(offset: i64) -> Entry {
    Entry {
        record: Some(Record {
            topic: "events".into(),
            offset,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn entries(dir: &Path) -> Vec<Entry> {
    let mut journal = open_journal(dir).unwrap();
    let mut seen = Vec::new();
    journal
        .recover(None, &mut |e, _| {
            seen.push(e);
            Ok(())
        })
        .unwrap();
    seen
}

#[test]
fn appends_are_read_back_and_recovered() {
    let _turn = turn();
    let dir = scratch("append").join("a/b/store");
    let mut journal = open_journal(&dir).unwrap();
    assert!(!journal.fenced() && journal.end() == 0);
    let first = journal.append(&record(0)).unwrap();
    let second = journal.append(&record(1)).unwrap();
    assert_eq!(first.at, FRAME_HEADER as i64);
    assert_eq!(second.at, first.at + first.size + FRAME_HEADER as i64);
    assert_eq!(journal.end(), second.at + second.size);
    assert!(journal.fenced());
    assert_eq!(journal.read(first).unwrap(), record(0));
    assert_eq!(journal.read(second).unwrap(), record(1));
    assert!(journal
        .read(dostoevsky_core::journal::Location {
            at: first.at + 1,
            size: first.size
        })
        .is_err());
    // The size cap: an append that would pass it is refused and changes nothing.
    let room = journal.end() + encode_frame(&record(2)).unwrap().len() as i64;
    assert!(matches!(
        journal.append_within(&record(2), room - 1),
        Err(JournalError::Full)
    ));
    journal.append_within(&record(2), room).unwrap();
    journal.close();
    assert_eq!(entries(&dir), [record(0), record(1), record(2)]);
    let mode = std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(dir.join("journal.v1")).unwrap());
    assert_eq!(mode & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(scratch("append"));
}

#[test]
fn a_journal_with_frames_refuses_writes_until_it_is_recovered() {
    let _turn = turn();
    let dir = scratch("unrecovered");
    let mut journal = open_journal(&dir).unwrap();
    assert!(journal.recovered(), "a new journal is empty and can be written at once");
    let locations: Vec<_> = (0..3).map(|i| journal.append(&record(i)).unwrap()).collect();
    journal.close();
    let before = std::fs::read(dir.join("journal.v1")).unwrap();

    // Opened again, the journal does not yet know where its frames end. A write now would start at byte 0.
    let mut journal = open_journal(&dir).unwrap();
    assert!(!journal.recovered() && journal.end() == 0);
    for refused in [
        journal.append(&record(9)).map(|_| ()),
        journal.append_within(&record(9), 1 << 30).map(|_| ()),
        journal.write_frames(&encode_frame(&record(9)).unwrap()),
        journal.write_frames(b""),
    ] {
        let refused = refused.unwrap_err();
        assert!(matches!(refused, JournalError::NotRecovered), "{refused}");
    }
    assert_eq!(
        std::fs::read(dir.join("journal.v1")).unwrap(),
        before,
        "not one byte of the file changed"
    );
    // Reading does not need recovery, and every earlier frame is there.
    for (i, loc) in locations.iter().enumerate() {
        assert_eq!(journal.read(*loc).unwrap(), record(i as i64));
    }

    // A recovery that fails leaves the journal refusing writes.
    let failed = journal.recover(None, &mut |_, _| Err("no".into())).unwrap_err();
    assert_eq!(failed.to_string(), "replay at 0: no");
    assert!(matches!(journal.append(&record(9)), Err(JournalError::NotRecovered)));
    assert_eq!(std::fs::read(dir.join("journal.v1")).unwrap(), before);
    journal.close();

    // After a recovery that succeeds, the next frame goes after the last one.
    let mut journal = open_journal(&dir).unwrap();
    let mut seen = 0;
    journal
        .recover(None, &mut |_, _| {
            seen += 1;
            Ok(())
        })
        .unwrap();
    assert!(journal.recovered() && seen == 3 && journal.end() == before.len() as i64);
    let fourth = journal.append(&record(3)).unwrap();
    assert_eq!(fourth.at, before.len() as i64 + FRAME_HEADER as i64);
    journal.close();
    let after = std::fs::read(dir.join("journal.v1")).unwrap();
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "the earlier frames are byte for byte what they were"
    );
    assert_eq!(entries(&dir), [record(0), record(1), record(2), record(3)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_gives_the_decoder_s_reason_alone() {
    let _turn = turn();
    let dir = scratch("read-decode");
    std::fs::create_dir_all(&dir).unwrap();
    // A frame whose checks pass and whose payload is not an entry.
    let payload = br#"{"Record":{"Offset":"x"}}"#;
    let mut frame = encode_frame(&record(0)).unwrap()[..8].to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&dostoevsky_format::crc32c::checksum(payload).to_be_bytes());
    let header_check = dostoevsky_format::crc32c::checksum(&frame);
    frame.extend_from_slice(&header_check.to_be_bytes());
    frame.extend_from_slice(payload);
    std::fs::write(dir.join("journal.v1"), &frame).unwrap();
    let mut journal = open_journal(&dir).unwrap();
    let loc = dostoevsky_core::journal::Location {
        at: FRAME_HEADER as i64,
        size: payload.len() as i64,
    };
    let from_read = journal.read(loc).unwrap_err();
    assert!(matches!(from_read, JournalError::Decode(_)), "{from_read}");
    assert!(!from_read.to_string().starts_with("frame at"), "{from_read}");
    // Recovery names the frame, as Go's recovery does.
    let from_recover = journal.recover(None, &mut |_, _| Ok(())).unwrap_err();
    assert!(from_recover.to_string().starts_with("frame at 0: "), "{from_recover}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_process_holds_a_directory_at_a_time() {
    let _turn = turn();
    let dir = scratch("lock");
    let held = open_journal(&dir).unwrap();
    assert!(matches!(open_journal(&dir), Err(JournalError::Locked(_))));
    held.close();
    open_journal(&dir).unwrap().close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_directory_with_a_temporary_journal_and_no_journal_is_refused() {
    let _turn = turn();
    let dir = scratch("incomplete");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".journal.tmp"), b"x").unwrap();
    let refused = open_journal(&dir).map(|_| ()).unwrap_err();
    assert!(matches!(refused, JournalError::IncompleteBackup(_)));
    assert!(refused.to_string().starts_with("incomplete backup directory: "));
    assert!(!dir.join("journal.v1").exists() && !dir.join("journal.lock").exists());
    // With a journal beside it the temporary file is no obstacle.
    std::fs::write(dir.join("journal.v1"), b"").unwrap();
    open_journal(&dir).unwrap().close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_write_or_sync_stops_the_journal_until_it_is_opened_again() {
    let _turn = turn();
    for (point, bytes_reach_the_file) in [("journal.write", false), ("journal.sync", true)] {
        let dir = scratch("failed");
        let mut journal = open_journal(&dir).unwrap();
        journal.append(&record(0)).unwrap();
        let end = journal.end();
        seam::arm(point, false, 0).unwrap();
        let refused = journal.append(&record(1)).unwrap_err();
        assert!(seam::disarm(), "{point} was reached");
        let text = format!("journal write requires reopen: injected failure at {point}");
        assert_eq!(refused.to_string(), text);
        assert_eq!(journal.end(), end, "the end does not move");
        // The point is spent, and still nothing is accepted: what the file holds is not known.
        assert_eq!(journal.append(&record(2)).unwrap_err().to_string(), text);
        assert_eq!(journal.write_frames(b"x").unwrap_err().to_string(), text);
        journal.close();
        let size = std::fs::metadata(dir.join("journal.v1")).unwrap().len() as i64;
        assert_eq!(size > end, bytes_reach_the_file, "{point}");
        // Opened again, the journal holds the frame only if its bytes were written.
        let want: Vec<Entry> = (0..1 + i64::from(bytes_reach_the_file)).map(record).collect();
        assert_eq!(entries(&dir), want, "{point}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_directory_that_cannot_be_synced_is_not_opened() {
    let _turn = turn();
    let dir = scratch("dirsync").join("new/store");
    // The first directory synced is the parent of the store.
    seam::arm("dirsync", false, 0).unwrap();
    let refused = open_journal(&dir).map(|_| ()).unwrap_err();
    assert!(seam::disarm());
    assert!(matches!(refused, JournalError::Injected(_)), "{refused}");
    assert_eq!(refused.to_string(), "injected failure at dirsync");
    assert!(
        dir.is_dir() && !dir.join("journal.v1").exists(),
        "the directories exist; no journal was made"
    );
    // A level further up fails the same way: every level is synced on every call, new or not.
    seam::arm("dirsync", false, 1).unwrap();
    assert!(mkdir_durable(&dir).is_err());
    assert!(seam::disarm());
    mkdir_durable(&dir).unwrap();
    let _ = std::fs::remove_dir_all(scratch("dirsync"));
}

const CHILD: &str = "DOST_JOURNAL_KILL_CHILD";

/// Runs only in the process the next test starts: appends two entries, the second with a kill point armed.
#[test]
fn child_appends_with_a_kill_point() {
    let Some(spec) = std::env::var_os(CHILD) else {
        return;
    };
    let spec = spec.into_string().unwrap();
    let (point, dir) = spec.split_once('=').unwrap();
    let mut journal = open_journal(Path::new(dir)).unwrap();
    journal.append(&record(0)).unwrap();
    seam::arm(point, true, 0).unwrap();
    let _ = journal.append(&record(1));
    eprintln!("the process outlived its kill point");
    std::process::exit(3);
}

#[test]
fn a_process_killed_at_a_journal_point_leaves_a_journal_that_opens() {
    let _turn = turn();
    for (point, second_survives) in [("journal.write", false), ("journal.sync", true)] {
        let dir = scratch(&format!("kill-{point}"));
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_appends_with_a_kill_point", "--test-threads=1"])
            .env(CHILD, format!("{point}={}", dir.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(child.status.signal(), Some(9), "{point}: {:?}", child.status);
        assert_eq!(
            String::from_utf8_lossy(&child.stderr),
            format!("seam: killing at {point}, pass 1\n"),
            "the kill line and nothing else"
        );
        // The dead process's locks are gone, and the journal holds what had been written before it died: the
        // first entry always, the second only when the kill came after its write.
        let want: Vec<Entry> = (0..1 + i64::from(second_survives)).map(record).collect();
        assert_eq!(entries(&dir), want, "{point}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
