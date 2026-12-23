//! The segment log on disk: what a process killed at each of its points leaves behind, and what opening does with
//! leftovers and gaps.

#![cfg(unix)]

use crate::logstate::{LogState, Partition};
use crate::seam;
use crate::seglayer::{
    open_seg_log, open_seg_log_as, seg_name, seg_tmp_name, MarkWhen, SegError, SegLog, IDX_CACHE_SIZE,
};
use dostoevsky_format::frame3::{append_record3, Record3};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-seglayer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn state() -> LogState {
    let mut st = LogState::new();
    st.ensure(Partition {
        topic: b"events".to_vec(),
        number: 0,
    })
    .unwrap();
    st
}

/// The frames of records `from..to` of partition ID 0.
fn records(from: u64, to: u64) -> Vec<u8> {
    let mut frames = Vec::new();
    for offset in from..to {
        let record = Record3 {
            partition: 0,
            offset,
            time: 1,
            key: b"k",
            id: b"",
            value: b"some value",
        };
        append_record3(&mut frames, &record).unwrap();
    }
    frames
}

/// How many records of partition ID 0 the log holds once it is opened again, and what opening cut off.
fn reopened(dir: &Path) -> (i64, i64) {
    let log = open_seg_log(dir).unwrap();
    let next = log.state().part(0).unwrap().next;
    (next, log.active().unwrap().torn().bytes)
}

const CHILD: &str = "DOST_SEGLAYER_KILL_CHILD";

/// Runs only in the process the next test starts: appends three records, then three more with a kill point armed.
#[test]
fn child_appends_with_a_kill_point() {
    let Some(spec) = std::env::var_os(CHILD) else {
        return;
    };
    let spec = spec.into_string().unwrap();
    let (point, dir) = spec.split_once('=').unwrap();
    // A segment that grows, whatever the environment says: the test counts the bytes opening cuts off the
    // file. What a kill leaves in a full-length segment is `seglayer_full_tests`'s.
    let mut log = open_seg_log_as(Path::new(dir), false, MarkWhen::default()).unwrap();
    log.start(&state().snapshot(1, 0)).unwrap();
    log.append(&records(0, 3)).unwrap();
    seam::arm(point, true, 0).unwrap();
    let _ = log.append(&records(3, 6));
    eprintln!("the process outlived its kill point");
    std::process::exit(3);
}

#[test]
fn a_process_killed_at_a_segment_point_leaves_a_log_that_opens() {
    let _turn = crate::seam::test_turn();
    let second = records(3, 6).len() as i64;
    // The point, the records the log holds afterwards, and the bytes opening cuts off.
    for (point, held, cut) in [
        ("segment.write", 3, 0),
        ("segment.sync", 6, 0),
        // Half of the second append reached the file: not a whole number of frames, so the last one is torn.
        ("workflow.mid_append", 4, second / 2 - second / 3),
    ] {
        let dir = scratch(&format!("kill-{point}"));
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "seglayer_tests::child_appends_with_a_kill_point",
                "--test-threads=1",
            ])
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
        assert_eq!(reopened(&dir), (held, cut), "{point}");
        // Opened a second time there is nothing left to cut.
        assert_eq!(reopened(&dir), (held, 0), "{point}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn opening_removes_leftovers_and_refuses_a_gap() {
    let _turn = crate::seam::test_turn();
    let dir = scratch("open");
    let mut log = open_seg_log(&dir).unwrap();
    assert!(log.active().is_none() && log.state().is_empty());
    assert!(matches!(log.append(&records(0, 1)), Err(SegError::NotStarted)));
    let mut st = state();
    log.start(&st.snapshot(1, 0)).unwrap();
    assert!(matches!(log.start(&st.snapshot(1, 0)), Err(SegError::AlreadyStarted)));
    for round in 0..3 {
        log.append(&records(round, round + 1)).unwrap();
        st.apply_record(0, round).unwrap();
        log.roll(&st.snapshot(2, 0)).unwrap();
    }
    assert_eq!(log.ids(), [1, 2, 3]);
    assert!(log.idx_err().is_none());
    log.close();
    // A segment that was being created when the process died, and a file that is not a segment.
    std::fs::write(dir.join(seg_tmp_name(5)), b"half a segment").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    // Go removes a staging file whatever bytes its name holds between "seg-" and ".tmp", and leaves any other
    // name that is not UTF-8 alone.
    use std::os::unix::ffi::OsStrExt;
    let odd_staging = dir.join(std::ffi::OsStr::from_bytes(b"seg-\xff\xfe.tmp"));
    let odd_other = dir.join(std::ffi::OsStr::from_bytes(b"seg-\xff.log"));
    // Some file systems refuse a name that is not UTF-8: APFS answers EILSEQ, "Illegal byte sequence". There the
    // two names cannot exist, the engine can never meet one, and that part of the test is skipped and says so.
    // Any other failure to create them is a failure of the test.
    let byte_names = std::fs::write(&odd_staging, b"x").and_then(|()| std::fs::write(&odd_other, b"x"));
    if let Err(e) = &byte_names {
        assert!(
            name_refused(e),
            "creating a name that is not UTF-8 failed for another reason: {e}"
        );
        let _ = std::fs::remove_file(&odd_staging);
        eprintln!("SKIPPED: names that are not UTF-8: the scratch file system refuses them ({e})");
    }
    let log = open_seg_log(&dir).unwrap();
    assert!(!dir.join(seg_tmp_name(5)).exists() && dir.join("notes.txt").exists());
    if byte_names.is_ok() {
        assert!(!odd_staging.exists() && odd_other.exists());
    }
    assert_eq!((log.ids().to_vec(), log.active().unwrap().id()), (vec![1, 2, 3], 4));
    log.close();
    // A sealed segment gone from the middle.
    std::fs::remove_file(dir.join(seg_name(2))).unwrap();
    let refused = open_seg_log(&dir).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "dostoevsky: the log is corrupt: a committed segment failed validation: segment 2: the segment is missing \
         (segments 1 and 3 are present)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether an error says the file system does not take the name as a name: EILSEQ, or the kind Rust gives such
/// errors. A full disk, a missing directory or a refused permission is not that.
fn name_refused(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::InvalidFilename || e.raw_os_error() == Some(EILSEQ)
}

/// The number of "illegal byte sequence" on this system. The rule and its test share it.
const EILSEQ: i32 = if cfg!(any(target_os = "macos", target_os = "ios")) {
    92
} else if cfg!(any(target_os = "freebsd", target_os = "dragonfly")) {
    86
} else {
    84
};

#[test]
fn only_a_refused_name_is_a_reason_to_skip() {
    let refused = std::io::Error::from_raw_os_error(EILSEQ);
    assert!(name_refused(&refused), "{refused}");
    assert!(name_refused(&std::io::Error::from(std::io::ErrorKind::InvalidFilename)));
    for other in [
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::StorageFull,
        std::io::ErrorKind::ReadOnlyFilesystem,
        std::io::ErrorKind::InvalidInput,
    ] {
        assert!(!name_refused(&std::io::Error::from(other)), "{other:?}");
    }
    // ENOSPC, EACCES, ENOENT, EROFS and EINVAL by number.
    for code in [28, 13, 2, 30, 22] {
        assert!(!name_refused(&std::io::Error::from_raw_os_error(code)), "{code}");
    }
}

/// Every file of a directory with its bytes.
fn snapshot(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap()))
        .collect()
}

#[test]
fn a_segment_that_may_not_be_retired_keeps_every_file() {
    let _turn = crate::seam::test_turn();
    use crate::segmented_node::{range_bytes, retire_segment, write_segment_range};
    let dir = scratch("retire");
    let mut log = open_seg_log(&dir).unwrap();
    let mut st = state();
    log.start(&st.snapshot(1, 0)).unwrap();
    for round in 0..2u64 {
        let frames = records(round * 3, round * 3 + 3);
        let start = log.active().unwrap().end();
        log.append(&frames).unwrap();
        // The node tells the index about each record it appended, and where.
        let mut at = 0;
        while at < frames.len() {
            let (_, body, n) = dostoevsky_format::frame3::read_frame3(&frames[at..]).unwrap();
            log.observe(
                &dostoevsky_format::frame3::parse_record3(body).unwrap(),
                start + at as i64,
            );
            at += n;
        }
        for offset in round * 3..round * 3 + 3 {
            st.apply_record(0, offset).unwrap();
            log.state.apply_record(0, offset).unwrap();
        }
        log.roll(&st.snapshot(round + 2, 0)).unwrap();
    }
    // Segment 1 holds offsets 0 to 2, segment 2 holds 3 to 5, segment 3 is active.
    assert_eq!((log.ids().to_vec(), log.active().unwrap().id()), (vec![1, 2], 3));
    write_segment_range(&log, 1).unwrap();
    let whole = snapshot(&dir);
    let floor = |log: &mut crate::seglayer::SegLog, at: i64| log.state.part_mut(0).unwrap().base = at;
    // Not the oldest sealed segment, the active segment, and a segment there is not.
    for id in [2, 3, 9] {
        floor(&mut log, 6);
        assert_eq!(retire_segment(&mut log, id).unwrap(), None, "segment {id}");
        assert_eq!(snapshot(&dir), whole, "segment {id}: every file is in place");
        assert_eq!(log.ids(), [1, 2]);
    }
    // The oldest, while a record in it is at or above the floor.
    for at in [0, 1, 2] {
        floor(&mut log, at);
        assert_eq!(retire_segment(&mut log, 1).unwrap(), None, "floor {at}");
        assert_eq!(snapshot(&dir), whole, "floor {at}: every file is in place");
        assert_eq!(log.ids(), [1, 2]);
    }
    assert!(log.failed().is_none());
    // Below the floor in whole, it goes: the range file first, then the segment and its side files.
    floor(&mut log, 3);
    let size = whole[&seg_name(1)].len() as i64;
    assert_eq!(retire_segment(&mut log, 1).unwrap(), Some(size));
    let left = snapshot(&dir);
    assert!(
        left.keys().all(|name| !name.starts_with("seg-0000000000000001")),
        "{:?}",
        left.keys()
    );
    assert_eq!(left["RANGE"], range_bytes(2, 3));
    assert_eq!(left[&seg_name(2)], whole[&seg_name(2)]);
    assert_eq!(log.ids(), [2]);
    // The next one is not below the floor.
    assert_eq!(retire_segment(&mut log, 2).unwrap(), None);
    assert_eq!(snapshot(&dir), left);
    log.close();

    // A sealed segment whose index file is missing. The index is a cache of what the segment holds: whoever
    // needs it rebuilds it from the segment and writes the file again. That is the one kind of write a refusal
    // to retire can make, and the one kind a log that has stopped still makes.
    let idx = dir.join(dostoevsky_format::segindex::idx_name(2));
    let hint = std::fs::read(&idx).unwrap();
    let without = |dir: &Path| {
        let mut files = snapshot(dir);
        files.remove(&dostoevsky_format::segindex::idx_name(2));
        files
    };
    let rest = without(&dir);
    for stopped in [false, true] {
        let mut log = open_seg_log(&dir).unwrap();
        log.state.part_mut(0).unwrap().base = 3;
        std::fs::remove_file(&idx).unwrap();
        if stopped {
            let _ = log.fail(crate::seglayer::SegError::NotStarted);
            // A stopped log appends nothing and rolls nothing, and still reads a sealed segment.
            assert!(log.append(&records(6, 7)).is_err());
            assert_eq!(log.read_record(0, 4).unwrap().offset, 4);
        } else {
            assert_eq!(
                retire_segment(&mut log, 2).unwrap(),
                None,
                "offsets 3 to 5 are at or above the floor"
            );
        }
        assert_eq!(
            std::fs::read(&idx).unwrap(),
            hint,
            "the index file is written again, as it was"
        );
        assert_eq!(without(&dir), rest, "and nothing else has changed");
        log.close();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The frames of records `from..to` of partition ID 0, each with the message ID `m<offset>`.
fn records_with_ids(from: u64, to: u64) -> Vec<u8> {
    let mut frames = Vec::new();
    for offset in from..to {
        let id = format!("m{offset}");
        let record = Record3 {
            partition: 0,
            offset,
            time: 1,
            key: b"k",
            id: id.as_bytes(),
            value: b"some value",
        };
        append_record3(&mut frames, &record).unwrap();
    }
    frames
}

/// After a start no filter is in memory, and the first lookup of an ID goes through every sealed segment: their
/// filters are read together before it goes, and it finds what it found when they were read one by one; a second
/// lookup reads none again.
#[test]
fn the_first_lookup_of_an_id_reads_the_sealed_filters_together() {
    let _turn = crate::seam::test_turn();
    const SEALED: u64 = 6;
    let dir = scratch("filters-at-once");
    {
        let mut log = open_seg_log(&dir).unwrap();
        log.enable_id_filters();
        let mut st = state();
        log.start(&st.snapshot(1, 0)).unwrap();
        for round in 0..SEALED {
            let frames = records_with_ids(round * 3, round * 3 + 3);
            let start = log.active().unwrap().end();
            log.append(&frames).unwrap();
            let mut at = 0;
            while at < frames.len() {
                let (_, body, n) = dostoevsky_format::frame3::read_frame3(&frames[at..]).unwrap();
                log.observe(
                    &dostoevsky_format::frame3::parse_record3(body).unwrap(),
                    start + at as i64,
                );
                at += n;
            }
            for offset in round * 3..round * 3 + 3 {
                st.apply_record(0, offset).unwrap();
                log.state.apply_record(0, offset).unwrap();
            }
            log.roll(&st.snapshot(round + 2, 0)).unwrap();
        }
        assert_eq!(log.ids().len() as u64, SEALED);
    }
    for id in 1..=SEALED {
        let name = dostoevsky_format::idfilter::filter_name(id);
        assert!(dir.join(&name).exists(), "segment {id} has its filter file {name}");
    }
    // Opened again, as after a start: no filter in memory.
    let mut log = open_seg_log(&dir).unwrap();
    log.enable_id_filters();
    let mut found = Vec::new();
    log.find_ids(0, b"m4", SEALED as usize, &mut |segment, _, _, _| {
        found.push(segment);
        false
    })
    .unwrap();
    assert_eq!(
        log.filters_read_at_once, SEALED,
        "every sealed segment's filter read before the lookup went"
    );
    // Offset 4 was appended in the second round, so it is in segment 2.
    assert_eq!(found, [2]);
    let mut none = Vec::new();
    log.find_ids(0, b"m99", SEALED as usize, &mut |segment, _, _, _| {
        none.push(segment);
        false
    })
    .unwrap();
    assert!(none.is_empty());
    assert_eq!(
        log.filters_read_at_once, SEALED,
        "a second lookup reads no filter again"
    );
    assert!(log.failed().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Appends records `from..to` of partition ID 0 as the node does, telling the index of each, and seals the segment.
fn sealed_with(log: &mut SegLog, st: &mut LogState, from: u64, to: u64) {
    let frames = records(from, to);
    let start = log.active().unwrap().end();
    log.append(&frames).unwrap();
    let mut at = 0;
    while at < frames.len() {
        let (_, body, n) = dostoevsky_format::frame3::read_frame3(&frames[at..]).unwrap();
        log.observe(
            &dostoevsky_format::frame3::parse_record3(body).unwrap(),
            start + at as i64,
        );
        at += n;
    }
    for offset in from..to {
        st.apply_record(0, offset).unwrap();
        log.state.apply_record(0, offset).unwrap();
    }
    let next = log.active().unwrap().id() + 1;
    log.roll(&st.snapshot(next, 0)).unwrap();
}

/// Finding the segment that holds an offset reads no index but that segment's. The log has more sealed segments
/// than the cache holds indexes, and is opened anew, so that nothing is known of them; the offsets are asked for
/// in no order. A segment's first offsets are learnt the first time its index is loaded. Once every segment has
/// been met, a read loads the index of the segment it lands in if the cache has not got it, and nothing else:
/// one load at most. A search that asks the indexes themselves loads those it passes through, several a read,
/// each pushing another out.
#[test]
fn a_read_far_from_the_last_one_loads_no_index_but_that_of_its_segment() {
    let _turn = crate::seam::test_turn();
    const SEALED: u64 = IDX_CACHE_SIZE as u64 + 12;
    const EACH: u64 = 3;
    let total = SEALED * EACH;
    let dir = scratch("locate-loads");
    let mut log = open_seg_log(&dir).unwrap();
    let mut st = state();
    log.start(&st.snapshot(1, 0)).unwrap();
    for round in 0..SEALED {
        sealed_with(&mut log, &mut st, round * EACH, (round + 1) * EACH);
    }
    assert!(log.idx_err().is_none());
    log.close();

    let mut log = open_seg_log(&dir).unwrap();
    assert_eq!((log.ids().len() as u64, log.counters().1), (SEALED, 0));
    // Every offset once, each far from the one before: 89 has no factor in common with the count.
    let scattered = |i: u64| (i * 89 + 7) % total;
    for i in 0..total {
        let offset = scattered(i);
        assert_eq!(log.locate(0, offset).unwrap().0, offset / EACH + 1, "offset {offset}");
    }
    // Each sealed segment's index was loaded once at least, and no read can do with fewer loads than these.
    assert!(log.counters().1 >= SEALED);
    for pass in 1..4 {
        for i in 0..total {
            let offset = scattered(i * pass + pass);
            let lands_in = offset / EACH + 1;
            let (cached, before) = (log.index_cached(lands_in), log.counters().1);
            assert_eq!(log.locate(0, offset).unwrap().0, lands_in, "offset {offset}");
            assert_eq!(
                log.counters().1 - before,
                u64::from(!cached),
                "offset {offset} lands in segment {lands_in}, whose index the cache {}",
                if cached { "had" } else { "had not" }
            );
        }
    }
    // What is not there is not found, as before, and costs no more.
    let before = log.counters().1;
    assert!(matches!(log.locate(0, total), Err(SegError::NotFound)));
    assert!(matches!(log.locate(7, 0), Err(SegError::NotFound)));
    assert!(log.counters().1 - before <= 1);

    // A segment sealed by this process is known from its sealing: a read that lands in it loads nothing.
    sealed_with(&mut log, &mut st, total, total + EACH);
    let before = log.counters().1;
    assert_eq!(log.locate(0, total + 1).unwrap().0, SEALED + 1);
    assert_eq!(log.counters().1, before);
    // And a retired segment is forgotten, its first offsets with it: what it held is not found, and nothing is
    // loaded to say so.
    assert!(log.first_offsets_kept(1) && log.first_offsets_kept(2));
    log.retire(1);
    assert!(!log.first_offsets_kept(1) && log.first_offsets_kept(2));
    let before = log.counters().1;
    assert!(matches!(log.locate(0, 1), Err(SegError::NotFound)));
    assert_eq!(log.counters().1, before);
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The identity hint's name is `seg-` and 16 lower-case hex digits and `.ident`, and nothing else is one: the
/// differential and the vector listing leave out exactly these names, so they must never match a file that holds
/// the store's data.
#[test]
fn an_identity_hint_is_named_by_one_pattern_alone() {
    use crate::seglayer::{ident_name, parse_ident_name};
    assert_eq!(ident_name(0xa1), "seg-00000000000000a1.ident");
    for id in [0, 1, 0xa1, u64::MAX] {
        assert_eq!(parse_ident_name(&ident_name(id)), Some(id), "{id}");
    }
    for name in [
        "seg-00000000000000A1.ident",
        "seg-0000000000000a1.ident",
        "seg-000000000000000a1.ident",
        "seg-00000000000000a1.ident.tmp",
        "seg-00000000000000a1.idents",
        "seg-00000000000000a1.Ident",
        "xseg-00000000000000a1.ident",
        "seg-00000000000000a1.log",
        "seg-00000000000000a1.idx",
        "seg-00000000000000a1.bloom",
        "seg-00000000000000a1.tmp",
        "seg-+0000000000000a1.ident",
        "seg-.ident",
        "RANGE",
        "FORMAT",
    ] {
        assert_eq!(parse_ident_name(name), None, "{name}");
    }
}

/// A log with filters and `sealed` sealed segments of three records each, the IDs `m<offset>`, closed.
fn filtered_log(dir: &Path, sealed: u64) {
    let mut log = open_seg_log(dir).unwrap();
    log.enable_id_filters();
    let mut st = state();
    log.start(&st.snapshot(1, 0)).unwrap();
    for round in 0..sealed {
        let frames = records_with_ids(round * 3, round * 3 + 3);
        let start = log.active().unwrap().end();
        log.append(&frames).unwrap();
        let mut at = 0;
        while at < frames.len() {
            let (_, body, n) = dostoevsky_format::frame3::read_frame3(&frames[at..]).unwrap();
            log.observe(
                &dostoevsky_format::frame3::parse_record3(body).unwrap(),
                start + at as i64,
            );
            at += n;
        }
        for offset in round * 3..round * 3 + 3 {
            st.apply_record(0, offset).unwrap();
            log.state.apply_record(0, offset).unwrap();
        }
        log.roll(&st.snapshot(round + 2, 0)).unwrap();
    }
    assert_eq!(log.ids().len() as u64, sealed);
    log.close();
}

/// How many full checks of a filter against its segment `f` makes.
fn full_checks<T>(f: impl FnOnce() -> T) -> (T, usize) {
    use std::sync::atomic::Ordering;
    let before = crate::seglayer::FILTER_FULL_CHECKS.load(Ordering::Relaxed);
    let value = f();
    (
        value,
        crate::seglayer::FILTER_FULL_CHECKS.load(Ordering::Relaxed) - before,
    )
}

/// A filter is trusted without opening its segment only while its identity hint names the segment's file as it is
/// and that very filter. A changed segment, a damaged or borrowed hint and another segment's filter are each checked
/// in full, and a filter that does not describe its segment is refused as before.
#[test]
fn a_filter_is_trusted_by_its_identity_hint_only_while_the_hint_names_its_segment() {
    use crate::seglayer::ident_name;
    use dostoevsky_format::idfilter::filter_name;
    let _turn = crate::seam::test_turn();
    let dir = scratch("filter-ident");
    filtered_log(&dir, 4);
    for id in 1..=4 {
        assert!(
            dir.join(ident_name(id)).exists(),
            "segment {id} has its hint, written at the seal"
        );
    }
    let log = open_seg_log(&dir).unwrap();
    let (read, checks) = full_checks(|| (1..=4).map(|id| log.read_filter(id).is_ok()).collect::<Vec<_>>());
    assert_eq!(
        (read, checks),
        (vec![true; 4], 0),
        "every hint stands: no segment is opened"
    );

    // Segment 1's file is touched: same bytes, another time. Checked in full, it passes, and the hint is written
    // again, so the next read trusts it.
    let seg1 = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join(seg_name(1)))
        .unwrap();
    seg1.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
        .unwrap();
    drop(seg1);
    let (ok, checks) = full_checks(|| log.read_filter(1).is_ok());
    assert_eq!((ok, checks), (true, 1));
    let (ok, checks) = full_checks(|| log.read_filter(1).is_ok());
    assert_eq!(
        (ok, checks),
        (true, 0),
        "the hint was written again after the check passed"
    );

    // A damaged hint, and one borrowed from another segment, match nothing.
    std::fs::write(dir.join(ident_name(2)), b"not a hint").unwrap();
    std::fs::copy(dir.join(ident_name(4)), dir.join(ident_name(3))).unwrap();
    let (read, checks) = full_checks(|| [2, 3].map(|id| log.read_filter(id).is_ok()));
    assert_eq!((read, checks), ([true, true], 2));

    // Segment 4's filter is replaced by segment 3's: the hint names another filter, the full check is made, and
    // it refuses a filter that describes another segment.
    std::fs::copy(dir.join(filter_name(3)), dir.join(filter_name(4))).unwrap();
    let (ok, checks) = full_checks(|| log.read_filter(4).is_ok());
    assert_eq!((ok, checks), (false, 1), "another segment's filter is refused");

    // Segment 3 grows behind its filter's back: the hint no longer names it, and the stale filter is refused.
    let mut seg3 = std::fs::read(dir.join(seg_name(3))).unwrap();
    seg3.extend_from_slice(&[0; 64]);
    std::fs::write(dir.join(seg_name(3)), &seg3).unwrap();
    let (ok, checks) = full_checks(|| log.read_filter(3).is_ok());
    assert_eq!((ok, checks), (false, 1), "a stale filter is refused");
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes segment `id`'s identity hint in its first form (version 1: the segment's identity and its filter's
/// checksum, no offsets), as the engine wrote it before the first offsets went into it.
fn write_version_1_hint(dir: &Path, id: u64) {
    use crate::seglayer::ident_name;
    use dostoevsky_format::idfilter::filter_name;
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir.join(seg_name(id))).unwrap();
    let mtime = (m.mtime() as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(m.mtime_nsec() as u64);
    let filter = std::fs::read(dir.join(filter_name(id))).unwrap();
    let mut b = b"DOSTIDN1".to_vec();
    for v in [m.ino(), m.size(), mtime] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&filter[filter.len() - 4..]);
    let check = dostoevsky_format::crc32c::checksum(&b);
    b.extend_from_slice(&check.to_le_bytes());
    std::fs::write(dir.join(ident_name(id)), b).unwrap();
}

/// A segment's first offsets are in its identity hint (version 2), written at the seal, whether or not the log keeps
/// filters: after a start, a read loads the index of the segment it lands in and no other, from the first read on.
#[test]
fn a_read_after_a_start_loads_only_the_index_of_its_segment() {
    let _turn = crate::seam::test_turn();
    const SEALED: u64 = IDX_CACHE_SIZE as u64 + 12;
    const EACH: u64 = 3;
    let total = SEALED * EACH;
    let dir = scratch("locate-hint-firsts");
    let mut log = open_seg_log(&dir).unwrap();
    let mut st = state();
    log.start(&st.snapshot(1, 0)).unwrap();
    for round in 0..SEALED {
        sealed_with(&mut log, &mut st, round * EACH, (round + 1) * EACH);
    }
    log.close();

    let mut log = open_seg_log(&dir).unwrap();
    assert_eq!((log.ids().len() as u64, log.counters().1), (SEALED, 0));
    for i in 0..total {
        let offset = (i * 89 + 7) % total;
        let lands_in = offset / EACH + 1;
        let (cached, before) = (log.index_cached(lands_in), log.counters().1);
        assert_eq!(log.locate(0, offset).unwrap().0, lands_in, "offset {offset}");
        assert_eq!(
            log.counters().1 - before,
            u64::from(!cached),
            "offset {offset} lands in segment {lands_in}"
        );
    }
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A hint of the first form still serves its filter, and is written again, with the first offsets, when the
/// segment's index is loaded: nothing is lost by the change, and the old form is not needed again.
#[test]
fn a_version_1_hint_still_serves_its_filter_and_is_written_again_with_the_offsets() {
    use crate::seglayer::ident_name;
    let _turn = crate::seam::test_turn();
    let dir = scratch("ident-v1");
    filtered_log(&dir, 4);
    for id in 1..=4 {
        write_version_1_hint(&dir, id);
        assert_eq!(std::fs::read(dir.join(ident_name(id))).unwrap().len(), 40);
    }
    let mut log = open_seg_log(&dir).unwrap();
    let (read, checks) = full_checks(|| (1..=4).map(|id| log.read_filter(id).is_ok()).collect::<Vec<_>>());
    assert_eq!(
        (read, checks),
        (vec![true; 4], 0),
        "the first form is trusted as before"
    );
    for offset in 0..12 {
        assert_eq!(log.locate(0, offset).unwrap().0, offset / 3 + 1);
    }
    for id in 1..=4 {
        let hint = std::fs::read(dir.join(ident_name(id))).unwrap();
        assert_eq!(&hint[..8], b"DOSTIDN2", "segment {id} has its hint written again");
    }
    let (read, checks) = full_checks(|| (1..=4).map(|id| log.read_filter(id).is_ok()).collect::<Vec<_>>());
    assert_eq!(
        (read, checks),
        (vec![true; 4], 0),
        "the hint with the offsets still names the filter"
    );
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A hint that is cut short, damaged, or names a segment's file as it no longer is gives its offsets to nobody: the
/// index is loaded as before, the read is answered, and the hint is written again with the offsets.
#[test]
fn a_hint_that_cannot_be_trusted_costs_one_index_load_and_is_written_again() {
    use crate::seglayer::ident_name;
    let _turn = crate::seam::test_turn();
    let dir = scratch("ident-firsts-untrusted");
    filtered_log(&dir, 6);
    // Each segment but the first is spoiled in a way of its own; segment 1 is the control.
    let hint = |id: u64| dir.join(ident_name(id));
    let whole = std::fs::read(hint(2)).unwrap();
    assert_eq!(&whole[..8], b"DOSTIDN2");
    std::fs::write(hint(2), &whole[..whole.len() - 1]).unwrap();
    let mut damaged = std::fs::read(hint(3)).unwrap();
    damaged[40] ^= 1;
    std::fs::write(hint(3), &damaged).unwrap();
    std::fs::write(hint(4), &whole[..20]).unwrap();
    let seg5 = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join(seg_name(5)))
        .unwrap();
    seg5.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
        .unwrap();
    drop(seg5);
    let mut log = open_seg_log(&dir).unwrap();
    let before = log.counters().1;
    for id in 1..=6u64 {
        let offset = (id - 1) * 3 + 1;
        assert_eq!(log.locate(0, offset).unwrap().0, id, "offset {offset}");
    }
    // Each of the four spoiled hints is met once, by the search or by the read that lands there, and an index that
    // a search has loaded is in the cache for the read after it: so the count is of all six reads together.
    let loaded = log.counters().1 - before;
    assert!(loaded >= 4, "{loaded} loads for four spoiled hints");
    for id in 1..=6u64 {
        let b = std::fs::read(hint(id)).unwrap();
        assert_eq!(&b[..8], b"DOSTIDN2", "segment {id}");
        assert!(b.len() >= 44, "segment {id} has its offsets again");
    }
    // Written again, they are read: a second start loads no index but the landing one.
    log.close();
    let mut log = open_seg_log(&dir).unwrap();
    for id in 1..=6u64 {
        let before = log.counters().1;
        assert_eq!(log.locate(0, (id - 1) * 3 + 1).unwrap().0, id);
        assert_eq!(log.counters().1 - before, 1, "segment {id}");
    }
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// With every hint trusted, a lookup still finds each ID in its segment and no other; retention takes a segment's
/// hint with it; opening removes a hint whose segment is gone and keeps the others.
#[test]
fn lookups_retention_and_opening_see_every_segment_with_hints() {
    use crate::seglayer::ident_name;
    use crate::segmented_node::{retire_segment, write_segment_range};
    let _turn = crate::seam::test_turn();
    const SEALED: u64 = 5;
    let dir = scratch("filter-ident-life");
    filtered_log(&dir, SEALED);
    // A hint left by a segment that is gone (Go's retention does not know it).
    std::fs::write(dir.join(ident_name(0x99)), b"left behind").unwrap();
    let mut log = open_seg_log(&dir).unwrap();
    assert!(
        !dir.join(ident_name(0x99)).exists(),
        "opening removes a hint whose segment is gone"
    );
    for id in 1..=SEALED {
        assert!(dir.join(ident_name(id)).exists(), "segment {id} keeps its hint");
    }
    log.enable_id_filters();
    let (found, checks) = full_checks(|| {
        (0..SEALED * 3)
            .map(|offset| {
                let mut found = Vec::new();
                log.find_ids(
                    0,
                    format!("m{offset}").as_bytes(),
                    SEALED as usize,
                    &mut |segment, _, _, _| {
                        found.push(segment);
                        false
                    },
                )
                .unwrap();
                found
            })
            .collect::<Vec<_>>()
    });
    let want: Vec<Vec<u64>> = (0..SEALED * 3).map(|offset| vec![offset / 3 + 1]).collect();
    assert_eq!(
        (found, checks),
        (want, 0),
        "each ID in its own segment, no segment opened for its filter"
    );

    // Retention: segment 1 holds offsets 0 to 2, below a floor of 3.
    write_segment_range(&log, 1).unwrap();
    log.state.part_mut(0).unwrap().base = 3;
    assert!(retire_segment(&mut log, 1).unwrap().is_some());
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("seg-0000000000000001"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(dir.join(ident_name(2)).exists());
    log.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn directory_covers_all_runs_after_reopen_and_retirement() {
    let _turn = crate::seam::test_turn();
    let dir = scratch("id-route");
    filtered_log(&dir, 21);
    let mut log = open_seg_log(&dir).unwrap();
    log.enable_id_filters();
    for i in 0..63 {
        let mut hits = Vec::new();
        log.find_ids(0, format!("m{i}").as_bytes(), 21, &mut |s, off, _, _| {
            hits.push((s, off));
            false
        })
        .unwrap();
        assert_eq!(hits, [(1 + i / 3, i)]);
    }
    log.retire(1);
    for (key, expected) in [("m1", vec![]), ("m4", vec![4]), ("m62", vec![62])] {
        let mut hits = Vec::new();
        log.find_ids(0, key.as_bytes(), 20, &mut |_, off, _, _| {
            hits.push(off);
            false
        })
        .unwrap();
        assert_eq!(hits, expected);
    }
    drop(log);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn directory_checkpoint_reuses_files_and_rejects_damage() {
    let _turn = crate::seam::test_turn();
    let dir = scratch("id-runs");
    filtered_log(&dir, 21);
    let root = dir.join("routing");
    std::fs::create_dir(&root).unwrap();
    let p = crate::node::Partition::new("events", 0);
    let mut log = open_seg_log(&dir).unwrap();
    log.enable_id_filters();
    let (cut, bytes, keep) = log.save_routes(&root, &p).unwrap();
    assert_eq!(cut, 63);
    assert_eq!(log.save_routes(&root, &p).unwrap().2, keep);
    drop(log);
    let mut log = open_seg_log(&dir).unwrap();
    log.enable_id_filters();
    log.load_routes(&root, cut, &bytes).unwrap();
    assert_eq!(log.index_loads, 0);
    let mut hits = vec![];
    log.find_ids(0, b"m7", 21, &mut |_, off, _, _| {
        hits.push(off);
        false
    })
    .unwrap();
    assert_eq!(hits, [7]);
    assert!(log.load_routes(&root, cut + 1, &bytes).is_err());
    let path = root.join(format!("route-{:016x}.bin", keep[0]));
    let mut data = std::fs::read(&path).unwrap();
    *data.last_mut().unwrap() ^= 1;
    std::fs::write(path, data).unwrap();
    assert!(log.load_routes(&root, cut, &bytes).is_err());
    drop(log);
    std::fs::remove_dir_all(dir).unwrap();
}
