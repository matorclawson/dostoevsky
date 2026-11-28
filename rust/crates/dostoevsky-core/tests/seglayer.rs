//! The segment log on disk: what a process killed at each of its points leaves behind, and what opening does with
//! leftovers and gaps.

#![cfg(unix)]

use dostoevsky_core::logstate::{LogState, Partition};
use dostoevsky_core::seam;
use dostoevsky_core::seglayer::{open_seg_log, seg_name, seg_tmp_name, SegError};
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
    let mut log = open_seg_log(Path::new(dir)).unwrap();
    log.start(&state().snapshot(1, 0)).unwrap();
    log.append(&records(0, 3)).unwrap();
    seam::arm(point, true, 0).unwrap();
    let _ = log.append(&records(3, 6));
    eprintln!("the process outlived its kill point");
    std::process::exit(3);
}

#[test]
fn a_process_killed_at_a_segment_point_leaves_a_log_that_opens() {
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
        assert_eq!(reopened(&dir), (held, cut), "{point}");
        // Opened a second time there is nothing left to cut.
        assert_eq!(reopened(&dir), (held, 0), "{point}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn opening_removes_leftovers_and_refuses_a_gap() {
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
    std::fs::write(&odd_staging, b"x").unwrap();
    std::fs::write(&odd_other, b"x").unwrap();
    let log = open_seg_log(&dir).unwrap();
    assert!(!dir.join(seg_tmp_name(5)).exists() && dir.join("notes.txt").exists());
    assert!(!odd_staging.exists() && odd_other.exists());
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
