//! Segments written to their full length (segment format version 4): what the file looks like, what opening makes
//! of a write that was torn sector by sector, what it refuses, and what a roll that stopped half-way leaves.

#![cfg(unix)]

use crate::logstate::{LogState, Partition};
use crate::seam;
use crate::seglayer::{
    check_seg_header, format_bytes, migrate_to_full, open_seg_log_as, seg_name, seg_spare_name, undo_migration,
    write_format, Mark, MarkWhen, MigrationStep, SegError, SegLog, StoreFormat, FULL_TAIL, MARK_AREA, SPARE_AFTER,
};
use crate::segmented_node::abandoned_first_init;
use dostoevsky_format::checkpoint3::{append_checkpoint3, F3_CP_END};
use dostoevsky_format::frame3::{append_record3, read_frame3, Record3};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;

/// The room for frames the segments of these tests are made with.
const ROOM: i64 = 64 << 10;
const BLOCK: i64 = 4096;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-seglayer-full-{name}-{}", std::process::id()));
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

/// The frames of records `from..to` of partition ID 0, each with a value of 300 bytes, none of them zero.
fn records(from: u64, to: u64) -> Vec<u8> {
    let value = [b'v'; 300];
    let mut frames = Vec::new();
    for offset in from..to {
        let record = Record3 {
            partition: 0,
            offset,
            time: 1,
            key: b"k",
            id: b"",
            value: &value,
        };
        append_record3(&mut frames, &record).unwrap();
    }
    frames
}

/// Appends records `from..to` in one write and tells the active segment's index of each, as the node does.
fn appended(log: &mut SegLog, from: u64, to: u64) {
    let mut at = end(log);
    log.append(&records(from, to)).unwrap();
    let value = [b'v'; 300];
    for offset in from..to {
        let record = Record3 {
            partition: 0,
            offset,
            time: 1,
            key: b"k",
            id: b"",
            value: &value,
        };
        log.observe(&record, at);
        at += records(offset, offset + 1).len() as i64;
    }
}

fn opened(dir: &Path, when: MarkWhen) -> SegLog {
    FULL_TAIL.store(ROOM, Ordering::Relaxed);
    open_seg_log_as(dir, true, when).unwrap()
}

fn refused(dir: &Path) -> String {
    FULL_TAIL.store(ROOM, Ordering::Relaxed);
    match open_seg_log_as(dir, true, MarkWhen::Before) {
        Err(SegError::Corrupt(e)) => e.reason,
        other => panic!("the log was not refused as corrupt: {other:?}"),
    }
}

/// A new version 4 log in a directory of its own, with its first segment.
fn started(name: &str, when: MarkWhen) -> (PathBuf, SegLog) {
    let dir = scratch(name);
    let mut log = opened(&dir, when);
    log.start(&state().snapshot(1, 0)).unwrap();
    (dir, log)
}

/// How many records of partition ID 0 the log holds.
fn held(log: &SegLog) -> i64 {
    log.state().part(0).unwrap().next
}

fn end(log: &SegLog) -> i64 {
    log.active().unwrap().end()
}

fn cut_off(log: &SegLog) -> i64 {
    log.active().unwrap().torn().bytes
}

/// The two mark slots of a full-length segment's image: where each lies and what it holds.
fn slots(image: &[u8]) -> [(usize, Option<Mark>); 2] {
    let limit = image.len() - MARK_AREA as usize;
    [limit, limit + BLOCK as usize].map(|at| (at, Mark::decode(&image[at..at + 32])))
}

fn newest(image: &[u8]) -> (usize, Mark) {
    slots(image)
        .into_iter()
        .filter_map(|(at, mark)| Some((at, mark?)))
        .max_by_key(|(_, mark)| mark.seq)
        .unwrap()
}

#[test]
fn a_full_length_segment_never_changes_its_size_and_keeps_what_was_appended() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("plain", MarkWhen::Before);
    let path = dir.join(seg_name(1));
    let size = std::fs::metadata(&path).unwrap().len() as i64;
    let data_start = log.active().unwrap().data_start();
    assert!(log.active().unwrap().is_full_length());
    assert_eq!(size, (data_start + ROOM + BLOCK - 1) / BLOCK * BLOCK + MARK_AREA);
    assert_eq!(newest(&std::fs::read(&path).unwrap()).1.end, data_start);
    log.append(&records(0, 3)).unwrap();
    log.append(&records(3, 5)).unwrap();
    let at = end(&log);
    assert_eq!(at, data_start + records(0, 5).len() as i64);
    log.close();
    let image = std::fs::read(&path).unwrap();
    assert_eq!(image.len() as i64, size, "appending overwrites zeros and adds nothing");
    assert_eq!(newest(&image).1.end, at, "the mark is at the end of what was appended");
    assert!(image[at as usize..(size - MARK_AREA) as usize].iter().all(|b| *b == 0));
    // Version 3 code refuses the segment by the number in its header.
    assert_eq!(
        check_seg_header(&image[..16]),
        Err("segment format version 4, expected 3".to_string())
    );
    let mut log = opened(&dir, MarkWhen::Before);
    assert_eq!((held(&log), cut_off(&log), end(&log)), (5, 0, at));
    assert_eq!(log.read_record(0, 4).unwrap().offset, 4);
    // It goes on where it stopped.
    log.append(&records(5, 6)).unwrap();
    drop(log);
    let log = opened(&dir, MarkWhen::Before);
    assert_eq!((held(&log), cut_off(&log)), (6, 0));
    assert_eq!(std::fs::metadata(&path).unwrap().len() as i64, size);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A kill does not tear a write; a device does, sector by sector and in any order. Every subset of the sectors of
/// a write that was never reported is put on the disk, for writes of one, two and five frames.
#[test]
fn a_write_torn_in_any_of_its_sectors_opens_to_the_whole_frames_before_the_first_gap() {
    let _turn = seam::test_turn();
    for when in [MarkWhen::Before, MarkWhen::Trailing] {
        for frames in [1u64, 2, 5] {
            let (dir, mut log) = started(&format!("sectors-{when:?}-{frames}"), when);
            let path = dir.join(seg_name(1));
            log.append(&records(0, 3)).unwrap();
            log.append(&records(3, 6)).unwrap();
            let at = end(&log) as usize;
            // Not closed: a mark that trails stays one write behind, as it is when a process is killed.
            drop(log);
            let base = std::fs::read(&path).unwrap();
            let limit = base.len() - MARK_AREA as usize;
            let write = records(6, 6 + frames);
            let one = write.len() / frames as usize;
            let (first, last) = (at / 512, (at + write.len() - 1) / 512);
            let sectors = last - first + 1;
            assert!(sectors <= 6, "{sectors} sectors are too many subsets");
            for subset in 0u32..(1 << sectors) {
                let mut image = base.clone();
                for i in (0..sectors).filter(|i| (subset >> i) & 1 == 1) {
                    let from = at.max((first + i) * 512);
                    let to = (at + write.len()).min((first + i + 1) * 512);
                    image[from..to].copy_from_slice(&write[from - at..to - at]);
                }
                let whole = (0..frames as usize)
                    .take_while(|k| image[at + k * one..at + (k + 1) * one] == write[k * one..(k + 1) * one])
                    .count();
                let remains = image[at + whole * one..limit].iter().rposition(|b| *b != 0);
                std::fs::write(&path, &image).unwrap();
                let what = format!("{when:?}, {frames} frames, sectors {subset:#b}");
                let log = opened(&dir, when);
                assert_eq!(held(&log), 6 + whole as i64, "{what}");
                assert_eq!(end(&log) as usize, at + whole * one, "{what}");
                assert_eq!(cut_off(&log), remains.map_or(0, |last| last as i64 + 1), "{what}");
                drop(log);
                // Opened a second time there is nothing left to cut, and beyond the end there are zeros only.
                let log = opened(&dir, when);
                assert_eq!((held(&log), cut_off(&log)), (6 + whole as i64, 0), "{what}");
                drop(log);
                let after = std::fs::read(&path).unwrap();
                assert_eq!(after.len(), base.len(), "{what}");
                assert!(after[at + whole * one..limit].iter().all(|b| *b == 0), "{what}");
                assert_eq!(newest(&after).1.end as usize, at + whole * one, "{what}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[test]
fn what_was_reported_as_written_and_is_not_there_is_refused() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("refusals", MarkWhen::Before);
    let path = dir.join(seg_name(1));
    log.append(&records(0, 3)).unwrap();
    let first = end(&log) as usize;
    log.append(&records(3, 6)).unwrap();
    let at = end(&log) as usize;
    drop(log);
    let base = std::fs::read(&path).unwrap();
    let (newest_at, mark) = newest(&base);
    assert_eq!(mark.end as usize, at);
    let missing = format!("data that was reported as written, up to {at}, is missing or damaged");

    // The device lost the last write: zeros where its records should be.
    let mut image = base.clone();
    image[first..at].fill(0);
    std::fs::write(&path, &image).unwrap();
    assert_eq!(refused(&dir), missing);

    // Zeros over the end of the last frame only.
    let mut image = base.clone();
    image[at - 8..at].fill(0);
    std::fs::write(&path, &image).unwrap();
    assert_eq!(refused(&dir), missing);

    // One bit, in the first write.
    let mut image = base.clone();
    image[first - 40] ^= 0x10;
    std::fs::write(&path, &image).unwrap();
    assert_eq!(refused(&dir), missing);

    // Both marks gone: nothing says how far the data reached, and nothing is guessed.
    let mut image = base.clone();
    for (slot, _) in slots(&base) {
        image[slot..slot + 32].fill(0);
    }
    std::fs::write(&path, &image).unwrap();
    refused(&dir);

    // The newest mark torn: the other one names the end of the write before, and the frames beyond it are whole.
    let mut image = base.clone();
    image[newest_at + 20] ^= 1;
    std::fs::write(&path, &image).unwrap();
    let log = opened(&dir, MarkWhen::Before);
    assert_eq!((held(&log), cut_off(&log), end(&log) as usize), (6, 0, at));
    drop(log);
    assert_eq!(newest(&std::fs::read(&path).unwrap()).1.end as usize, at);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a trailing mark costs, said as a test so that nobody finds it out later: the last write that was reported
/// lies beyond the mark until another write follows it or the idle mark is written, and its loss looks like the
/// end of the data.
#[test]
fn a_trailing_mark_is_one_write_behind_until_it_is_moved() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("trailing", MarkWhen::Trailing);
    let path = dir.join(seg_name(1));
    log.append(&records(0, 3)).unwrap();
    let first = end(&log) as usize;
    log.append(&records(3, 6)).unwrap();
    let at = end(&log) as usize;
    let behind = std::fs::read(&path).unwrap();
    assert_eq!(newest(&behind).1.end as usize, first);
    log.mark_now().unwrap();
    let moved = std::fs::read(&path).unwrap();
    assert_eq!(newest(&moved).1.end as usize, at);
    drop(log);

    // Lost while the mark was behind: not seen.
    let mut image = behind.clone();
    image[first..at].fill(0);
    std::fs::write(&path, &image).unwrap();
    let log = opened(&dir, MarkWhen::Trailing);
    assert_eq!((held(&log), cut_off(&log)), (3, 0));
    drop(log);

    // Lost after the mark was moved: refused.
    let mut image = moved.clone();
    image[first..at].fill(0);
    std::fs::write(&path, &image).unwrap();
    assert_eq!(
        refused(&dir),
        format!("data that was reported as written, up to {at}, is missing or damaged")
    );

    // Opening moves the mark to the end of the whole frames it finds, and closing leaves it there.
    std::fs::write(&path, &behind).unwrap();
    let log = opened(&dir, MarkWhen::Trailing);
    assert_eq!(held(&log), 6);
    log.close();
    assert_eq!(newest(&std::fs::read(&path).unwrap()).1.end as usize, at);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_that_stops_between_its_sync_and_its_mark_is_kept() {
    let _turn = seam::test_turn();
    for (point, skip, kept) in [
        // The frames never reached the file.
        ("segment.write", 0, 3),
        // They did, and were not synced: whole frames, kept as version 3 keeps them.
        ("segment.sync", 0, 6),
        // Synced, and the mark was not written.
        ("segment.write", 1, 6),
        // The mark was written and not synced.
        ("segment.sync", 1, 6),
    ] {
        let (dir, mut log) = started(&format!("stops-{point}-{skip}"), MarkWhen::Before);
        log.append(&records(0, 3)).unwrap();
        seam::arm(point, false, skip).unwrap();
        let failed = log.append(&records(3, 6)).unwrap_err();
        assert!(seam::disarm(), "{point} {skip}");
        assert!(
            matches!(failed.root(), SegError::Injected(_)),
            "{point} {skip}: {failed}"
        );
        assert!(
            log.append(&records(3, 6)).is_err(),
            "a log that failed takes nothing more"
        );
        drop(log);
        let log = opened(&dir, MarkWhen::Before);
        assert_eq!((held(&log), cut_off(&log)), (kept, 0), "{point} {skip}");
        let at = end(&log);
        drop(log);
        let image = std::fs::read(dir.join(seg_name(1))).unwrap();
        assert_eq!(newest(&image).1.end, at, "{point} {skip}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_roll_cuts_the_old_segment_to_its_data_and_opening_finishes_a_cut_that_stopped() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("roll", MarkWhen::Before);
    let (one, two) = (dir.join(seg_name(1)), dir.join(seg_name(2)));
    let mut st = state();
    appended(&mut log, 0, 3);
    for offset in 0..3 {
        st.apply_record(0, offset).unwrap();
    }
    let at = end(&log);
    let full = std::fs::metadata(&one).unwrap().len() as i64;
    log.roll(&st.snapshot(2, 0)).unwrap();
    assert_eq!(
        std::fs::metadata(&one).unwrap().len() as i64,
        at,
        "sealed: cut to its data"
    );
    assert!(log.active().unwrap().is_full_length() && log.idx_err().is_none());
    assert_eq!(log.ids(), [1]);
    appended(&mut log, 3, 4);
    st.apply_record(0, 3).unwrap();
    assert_eq!(log.read_record(0, 1).unwrap().offset, 1);
    assert_eq!(log.read_record(0, 3).unwrap().offset, 3);

    // The next roll stops after the new segment is in place and before the old one is cut.
    let at = end(&log);
    seam::arm("segment.sync", false, 0).unwrap();
    let failed = log.roll(&st.snapshot(2, 0)).unwrap_err();
    assert!(seam::disarm());
    assert!(matches!(failed.root(), SegError::Injected(_)), "{failed}");
    assert_eq!(std::fs::metadata(&two).unwrap().len() as i64, full, "not cut yet");
    drop(log);
    let mut log = opened(&dir, MarkWhen::Before);
    assert_eq!(std::fs::metadata(&two).unwrap().len() as i64, at, "opening cut it");
    assert_eq!((log.ids(), held(&log), cut_off(&log)), (&[1, 2][..], 4, 0));
    for offset in 0..4 {
        assert_eq!(log.read_record(0, offset).unwrap().offset, offset);
    }
    let (_, loads, rebuilds) = log.counters();
    assert!(
        loads >= 2 && rebuilds >= 1,
        "segment 2 had no index file: {loads} loads, {rebuilds} rebuilt"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_that_has_no_room_is_refused_before_anything_is_written() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("room", MarkWhen::Before);
    let per = records(0, 1).len() as i64;
    let fit = (ROOM / per) as u64;
    assert!(log.active().unwrap().fits((fit as i64 * per) as usize));
    assert!(!log.active().unwrap().fits((ROOM + BLOCK) as usize));
    let failed = log.append(&records(0, fit + 13)).unwrap_err();
    assert!(
        failed.to_string().contains("the segment has no room for the frames"),
        "{failed}"
    );
    drop(log);
    let log = opened(&dir, MarkWhen::Before);
    assert_eq!((held(&log), cut_off(&log)), (0, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Waits for the thread that makes the next segment's file.
fn spare_made(log: &SegLog) {
    let begun = std::time::Instant::now();
    while !log.spare_ready() {
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(60),
            "no file was made ahead"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_roll_takes_the_file_that_was_made_ahead_and_does_without_one_that_is_not_ready() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("ahead", MarkWhen::Before);
    let per = records(0, 1).len() as i64;
    let mut st = state();
    let mut next = 0u64;
    let mut append = |log: &mut SegLog, st: &mut crate::logstate::LogState, n: u64| {
        appended(log, next, next + n);
        for offset in next..next + n {
            st.apply_record(0, offset).unwrap();
        }
        next += n;
    };
    // Below the threshold nothing is made ahead, and the roll makes the segment itself.
    SPARE_AFTER.store(4 * per, Ordering::Relaxed);
    append(&mut log, &mut st, 3);
    assert!(!dir.join(seg_spare_name(2)).exists() && !log.spare_ready());
    log.roll(&st.snapshot(2, 0)).unwrap();
    assert!(log.active().unwrap().is_full_length());
    let made_now = std::fs::metadata(dir.join(seg_name(2))).unwrap().len();

    // Past it the file is made by a thread, and the roll takes it: larger by the slack it was made with.
    append(&mut log, &mut st, 5);
    spare_made(&log);
    let spare = std::fs::metadata(dir.join(seg_spare_name(3))).unwrap().len();
    assert!(
        spare > made_now,
        "{spare} bytes made ahead, {made_now} made at the roll"
    );
    log.roll(&st.snapshot(2, 0)).unwrap();
    assert!(!dir.join(seg_spare_name(3)).exists() && !log.spare_ready());
    assert_eq!(std::fs::metadata(dir.join(seg_name(3))).unwrap().len(), spare);
    assert_eq!(log.ids(), [1, 2]);
    let image = std::fs::read(dir.join(seg_name(3))).unwrap();
    assert_eq!(newest(&image).1.end, log.active().unwrap().data_start());
    append(&mut log, &mut st, 5);
    spare_made(&log);
    // A log that stops with a file made ahead removes it before it is gone; one left by a process that died is
    // removed by opening.
    drop(log);
    assert!(!dir.join(seg_spare_name(4)).exists());
    std::fs::write(dir.join(seg_spare_name(4)), b"left by a process that died").unwrap();
    let mut log = opened(&dir, MarkWhen::Before);
    assert!(!dir.join(seg_spare_name(4)).exists());
    assert_eq!((log.ids(), held(&log), cut_off(&log)), (&[1, 2][..], 13, 0));
    for offset in 0..13 {
        assert_eq!(log.read_record(0, offset).unwrap().offset, offset);
    }
    SPARE_AFTER.store(4 << 20, Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The thread that makes a file ahead ends with the log: closed at once after the thread is started, the log
/// waits for it, and no file of it is left then or later.
#[test]
fn closing_the_log_waits_for_the_thread_that_makes_a_file_ahead_and_leaves_no_file() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("ahead-close", MarkWhen::Before);
    SPARE_AFTER.store(records(0, 1).len() as i64, Ordering::Relaxed);
    appended(&mut log, 0, 2);
    log.close();
    SPARE_AFTER.store(4 << 20, Ordering::Relaxed);
    assert!(!dir.join(seg_spare_name(2)).exists());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!dir.join(seg_spare_name(2)).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file under the spare's name that the thread did not make is not the thread's to remove: another opener of
/// the directory may be making it. The thread leaves it as it is, and the roll makes the segment itself.
#[test]
fn a_file_ahead_that_the_thread_did_not_make_is_left_alone() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("ahead-taken", MarkWhen::Before);
    let theirs = dir.join(seg_spare_name(2));
    std::fs::write(&theirs, b"another opener's").unwrap();
    SPARE_AFTER.store(records(0, 1).len() as i64, Ordering::Relaxed);
    appended(&mut log, 0, 2);
    log.close();
    SPARE_AFTER.store(4 << 20, Ordering::Relaxed);
    assert_eq!(std::fs::read(&theirs).unwrap(), b"another opener's");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The store opened again while the log before is still making a file ahead: the new log's file for the same
/// segment is made first, and the old log's thread, which then finds the name taken, leaves it. The new log's
/// roll takes it. Both logs append the same records, so the segment's bytes are the same whichever writes last.
#[test]
fn a_store_opened_again_keeps_its_file_made_ahead_when_the_log_before_makes_one_too() {
    let _turn = seam::test_turn();
    let (dir, mut before) = started("ahead-reopen", MarkWhen::Before);
    let mut again = opened(&dir, MarkWhen::Before);
    SPARE_AFTER.store(records(0, 1).len() as i64, Ordering::Relaxed);
    appended(&mut again, 0, 2);
    spare_made(&again);
    let spare = dir.join(seg_spare_name(2));
    let size = std::fs::metadata(&spare).unwrap().len();
    appended(&mut before, 0, 2);
    drop(before);
    SPARE_AFTER.store(4 << 20, Ordering::Relaxed);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(spare.exists(), "the new log's file made ahead was removed");
    let mut st = state();
    for offset in 0..2 {
        st.apply_record(0, offset).unwrap();
    }
    again.roll(&st.snapshot(2, 0)).unwrap();
    assert!(!spare.exists());
    assert_eq!(std::fs::metadata(dir.join(seg_name(2))).unwrap().len(), size);
    drop(again);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A mark is never set inside a retention checkpoint that is not complete, so one found there names data that
/// was reported as written and is gone: refused, not moved back to before the checkpoint.
#[test]
fn a_mark_inside_a_retention_checkpoint_that_is_not_complete_is_refused() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("cp-mark", MarkWhen::Before);
    appended(&mut log, 0, 3);
    let mut st = state();
    for offset in 0..3 {
        st.apply_record(0, offset).unwrap();
    }
    let mut cp = Vec::new();
    append_checkpoint3(&mut cp, &st.snapshot(2, 1)).unwrap();
    // Every frame of the checkpoint but its end.
    let mut part = 0;
    loop {
        let (typ, _, n) = read_frame3(&cp[part..]).unwrap();
        if typ == F3_CP_END {
            break;
        }
        part += n;
    }
    log.append(&cp[..part]).unwrap();
    let at = end(&log);
    drop(log);
    let missing = format!("data that was reported as written, up to {at}, is missing or damaged");
    assert_eq!(refused(&dir), missing);
    let _ = std::fs::remove_dir_all(&dir);
}

const CHILD: &str = "DOST_SEGLAYER_FULL_KILL_CHILD";

/// Runs only in the process the next test starts: appends three records to a version 4 log, then three more with
/// a kill point armed.
#[test]
fn child_appends_to_a_full_length_log_with_a_kill_point() {
    let Some(spec) = std::env::var_os(CHILD) else {
        return;
    };
    let spec = spec.into_string().unwrap();
    let (point, rest) = spec.split_once(':').unwrap();
    let (skip, dir) = rest.split_once('=').unwrap();
    let mut log = opened(Path::new(dir), MarkWhen::Before);
    log.start(&state().snapshot(1, 0)).unwrap();
    log.append(&records(0, 3)).unwrap();
    seam::arm(point, true, skip.parse().unwrap()).unwrap();
    let _ = log.append(&records(3, 6));
    eprintln!("the process outlived its kill point");
    std::process::exit(3);
}

#[test]
fn a_process_killed_at_any_point_of_a_write_leaves_a_full_length_log_that_opens() {
    let _turn = seam::test_turn();
    let second = records(3, 6).len() as i64;
    // The point and which pass of it, the records the log holds afterwards, and the bytes opening overwrites.
    for (point, skip, held_after, cut) in [
        ("segment.write", 0, 3, 0),
        ("segment.sync", 0, 6, 0),
        // Half of the second append reached the file: one whole frame and half of the next.
        ("workflow.mid_append", 0, 4, second / 2 - second / 3),
        // The frames are synced; the process dies before the mark is written, and before the mark is synced.
        ("segment.write", 1, 6, 0),
        ("segment.sync", 1, 6, 0),
    ] {
        let dir = scratch(&format!("kill-{point}-{skip}"));
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "seglayer_full_tests::child_appends_to_a_full_length_log_with_a_kill_point",
                "--test-threads=1",
            ])
            .env(CHILD, format!("{point}:{skip}={}", dir.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(child.status.signal(), Some(9), "{point} {skip}: {:?}", child.status);
        assert_eq!(
            String::from_utf8_lossy(&child.stderr),
            format!("seam: killing at {point}, pass {}\n", skip + 1),
            "the kill line and nothing else"
        );
        let log = opened(&dir, MarkWhen::Before);
        assert_eq!((held(&log), cut_off(&log)), (held_after, cut), "{point} {skip}");
        drop(log);
        // Opened a second time there is nothing left to overwrite.
        let log = opened(&dir, MarkWhen::Before);
        assert_eq!((held(&log), cut_off(&log)), (held_after, 0), "{point} {skip}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The store says its format in `FORMAT`, written before its first segment, and opening goes by the file: not by
/// what the caller asks for, and not by a segment's header alone.
#[test]
fn a_store_says_its_format_in_a_file_and_opening_goes_by_it() {
    let _turn = seam::test_turn();
    let (dir, mut log) = started("format", MarkWhen::Before);
    let format = dir.join("FORMAT");
    let said = std::fs::read(&format).unwrap();
    assert_eq!(said, format_bytes(StoreFormat::Full));
    assert_eq!(&said[..12], b"DOSTFMT\n\x04\x00\x00\x00");
    assert!(!dir.join("FORMAT.tmp").exists());
    log.append(&records(0, 2)).unwrap();
    log.close();
    let path = dir.join(seg_name(1));
    let image = std::fs::read(&path).unwrap();

    // The store's word goes before the caller's: one that asks for version 3 gets the store as it is.
    std::fs::write(dir.join("FORMAT.tmp"), b"left").unwrap();
    let log = open_seg_log_as(&dir, false, MarkWhen::Before).unwrap();
    assert!(log.is_full_length() && log.active().unwrap().is_full_length());
    assert_eq!(held(&log), 2);
    assert!(
        !dir.join("FORMAT.tmp").exists(),
        "what a write of the file left is removed"
    );
    drop(log);

    // A version 4 segment in a store that does not say 4 is refused.
    std::fs::remove_file(&format).unwrap();
    assert_eq!(
        refused(&dir),
        "the newest segment is version 4 and the store has no FORMAT that says so"
    );
    // So is a store whose migration was begun, and one whose file is not one of the two that are written.
    let unfinished = format_bytes(StoreFormat::Migrating);
    assert_eq!(&unfinished[8..12], b"\x04\x00\x01\x00");
    let mut flipped = said.clone();
    flipped[9] ^= 1;
    let mut longer = said.clone();
    longer.push(0);
    for (bytes, why) in [
        (&unfinished[..], "a migration to version 4 was begun and not finished"),
        (&said[..15], "invalid FORMAT"),
        (&flipped[..], "invalid FORMAT"),
        (&longer[..], "invalid FORMAT"),
        (&said[..0], "invalid FORMAT"),
    ] {
        std::fs::write(&format, bytes).unwrap();
        let refusal = open_seg_log_as(&dir, true, MarkWhen::Before).unwrap_err().to_string();
        assert!(refusal.contains(why), "{refusal}");
    }
    assert!(
        std::fs::read(&path).unwrap() == image,
        "a refusal changes nothing in the segment"
    );
    write_format(&dir, StoreFormat::Full).unwrap();
    assert_eq!(std::fs::read(&format).unwrap(), said);
    assert_eq!(held(&opened(&dir, MarkWhen::Before)), 2);

    // A version 3 store has no file, and is refused with one that says 4. Without it, it stays version 3 whatever
    // the caller asks for.
    let old = scratch("format-3");
    let mut log = open_seg_log_as(&old, false, MarkWhen::Before).unwrap();
    log.start(&state().snapshot(1, 0)).unwrap();
    log.close();
    assert!(!old.join("FORMAT").exists());
    write_format(&old, StoreFormat::Full).unwrap();
    assert_eq!(refused(&old), "FORMAT says version 4 and the newest segment is not");
    std::fs::remove_file(old.join("FORMAT")).unwrap();
    let log = opened(&old, MarkWhen::Before);
    assert!(!log.is_full_length() && !log.active().unwrap().is_full_length());
    drop(log);

    // A first start that stopped after the file and before the segment: the store is empty and says 4, the node
    // may clear it away as a first start that never completed, and a log started in it is version 4.
    let empty = scratch("format-empty");
    std::fs::create_dir_all(&empty).unwrap();
    write_format(&empty, StoreFormat::Full).unwrap();
    assert!(abandoned_first_init(&empty).unwrap());
    let mut log = open_seg_log_as(&empty, false, MarkWhen::Before).unwrap();
    assert!(log.is_full_length() && log.active().is_none());
    log.start(&LogState::new().snapshot(1, 0)).unwrap();
    assert!(log.active().unwrap().is_full_length());
    log.close();
    assert!(
        abandoned_first_init(&empty).unwrap(),
        "a first segment that holds nothing"
    );
    for dir in [dir, old, empty] {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A version 3 log is made a version 4 log where it lies: the active segment gets its zeros, its mark and its
/// header, the sealed one is not touched, and a migration that stopped after any of its steps is refused by
/// opening and finished by running it again.
#[test]
fn a_version_3_log_is_migrated_where_it_lies_and_a_migration_that_stopped_goes_on() {
    let _turn = seam::test_turn();
    FULL_TAIL.store(ROOM, Ordering::Relaxed);
    let stops = [
        None,
        Some(MigrationStep::Begun),
        Some(MigrationStep::Filled),
        Some(MigrationStep::Headed),
    ];
    for (number, stop) in stops.into_iter().enumerate() {
        let dir = scratch(&format!("migrate-{number}"));
        let (one, two) = (dir.join(seg_name(1)), dir.join(seg_name(2)));
        let mut log = open_seg_log_as(&dir, false, MarkWhen::Before).unwrap();
        log.start(&state().snapshot(1, 0)).unwrap();
        let mut st = state();
        appended(&mut log, 0, 3);
        for offset in 0..3 {
            st.apply_record(0, offset).unwrap();
        }
        log.roll(&st.snapshot(2, 0)).unwrap();
        appended(&mut log, 3, 5);
        let data_start = log.active().unwrap().data_start();
        log.close();
        let (sealed, before) = (std::fs::read(&one).unwrap(), std::fs::read(&two).unwrap());
        let at = before.len();
        assert!(!dir.join("FORMAT").exists() && check_seg_header(&before[..16]).is_ok());

        if stop.is_some() {
            assert!(migrate_to_full(&dir, stop).unwrap(), "{stop:?}");
            let refusal = open_seg_log_as(&dir, true, MarkWhen::Before).unwrap_err().to_string();
            assert!(refusal.contains("was begun and not finished"), "{refusal}");
            let stopped = std::fs::read(&two).unwrap();
            assert!(
                stopped[16..at] == before[16..],
                "{stop:?}: the frames lie where they lay"
            );
            // A migration that has not finished can be taken back: the store is what it was, to the byte.
            assert!(undo_migration(&dir).unwrap(), "{stop:?}");
            assert!(std::fs::read(&two).unwrap() == before, "{stop:?}: taken back");
            assert!(!dir.join("FORMAT").exists() && !undo_migration(&dir).unwrap());
            let log = open_seg_log_as(&dir, true, MarkWhen::Before).unwrap();
            assert!(!log.is_full_length() && held(&log) == 5, "{stop:?}");
            drop(log);
            assert!(migrate_to_full(&dir, stop).unwrap(), "{stop:?}");
        }
        assert!(migrate_to_full(&dir, None).unwrap(), "{stop:?}");
        assert!(!migrate_to_full(&dir, None).unwrap(), "{stop:?}: nothing is left to do");

        let image = std::fs::read(&two).unwrap();
        assert!(std::fs::read(&one).unwrap() == sealed, "{stop:?}: the sealed segment");
        assert_eq!(
            check_seg_header(&image[..16]),
            Err("segment format version 4, expected 3".to_string())
        );
        assert!(image[16..at] == before[16..], "{stop:?}: no frame was moved");
        let size = (data_start + ROOM + BLOCK - 1) / BLOCK * BLOCK + MARK_AREA;
        assert_eq!(image.len() as i64, size, "{stop:?}");
        assert!(image[at..(size - MARK_AREA) as usize].iter().all(|b| *b == 0));
        assert_eq!(newest(&image).1.end, at as i64, "{stop:?}: the mark");
        assert_eq!(
            std::fs::read(dir.join("FORMAT")).unwrap(),
            format_bytes(StoreFormat::Full)
        );

        // It opens as any version 4 log, reads what the version 3 segment holds, and goes on.
        let mut log = open_seg_log_as(&dir, false, MarkWhen::Before).unwrap();
        assert!(log.is_full_length() && log.active().unwrap().is_full_length());
        assert_eq!((held(&log), cut_off(&log), end(&log)), (5, 0, at as i64), "{stop:?}");
        assert_eq!(log.read_record(0, 1).unwrap().offset, 1);
        assert_eq!(log.read_record(0, 4).unwrap().offset, 4);
        appended(&mut log, 5, 6);
        log.close();
        let log = opened(&dir, MarkWhen::Before);
        assert_eq!((held(&log), cut_off(&log)), (6, 0), "{stop:?}");
        assert_eq!(std::fs::metadata(&two).unwrap().len() as i64, size);
        drop(log);
        // A migration that finished is not taken back, and nothing is changed by the refusal.
        let finished = std::fs::read(&two).unwrap();
        let refusal = undo_migration(&dir).unwrap_err().to_string();
        assert!(refusal.contains("a finished migration is not taken back"), "{refusal}");
        assert!(std::fs::read(&two).unwrap() == finished && dir.join("FORMAT").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    // A directory with no segment has nothing to migrate.
    let empty = scratch("migrate-empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(matches!(migrate_to_full(&empty, None), Err(SegError::NotStarted)));
    let _ = std::fs::remove_dir_all(&empty);
}
