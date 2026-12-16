//! A segmented store over several sealed segments, closed and opened again by a new node with nothing in memory,
//! in both segment formats: a version 3 store made before version 4 was asked for, and opened afterwards with it
//! asked for, stays version 3 and gives back everything; a version 4 store gives back everything after a cold
//! start. The format of a new store is chosen by the process's environment, so this file is a test binary of its
//! own with one test, and no other test sees the variable.

#[path = "../src/testing.rs"]
mod testing;

use dostoevsky_core::batch::Limits;
use dostoevsky_core::errors::Kind;
use dostoevsky_core::node::{Config, Context, Message, Node, Partition};
use dostoevsky_format::gobind::Slice;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Values of 128 KiB: 200 of them fill three segments of 8 MiB and begin a fourth.
const VALUE_BYTES: usize = 128 << 10;
const RECORDS: i64 = 200;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-format-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn open(dir: &Path) -> Arc<Node> {
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let c = Config {
        node: "a".into(),
        nodes,
        topics: Some([("events".to_string(), 1)].into_iter().collect()),
    };
    Node::open_segmented(dir, &c).unwrap()
}

fn events() -> Partition {
    Partition::new("events", 0)
}

/// Record `i`'s value: its number, then bytes that differ from one record to the next.
fn value(i: i64) -> Vec<u8> {
    let mut v = format!("{i}:").into_bytes();
    v.extend((0..VALUE_BYTES).map(|k| (k as i64 * 7 + i) as u8));
    v
}

fn message(i: i64) -> Message {
    Message {
        key: String::new(),
        value: Some(value(i)),
        id: format!("id{i}"),
    }
}

fn publish(n: &Arc<Node>, from: i64, to: i64) {
    let ctx = Context::background();
    for i in from..to {
        assert_eq!(n.publish(&ctx, "events", message(i)).unwrap().offset, i);
    }
}

/// Every value from offset 0 to the end, page by page.
fn read_all(n: &Node) -> Vec<Vec<u8>> {
    let limits = Limits {
        records: 64,
        bytes: 16 << 20,
    };
    let mut all = Vec::new();
    loop {
        match n.read_batch(&Context::background(), &events(), all.len() as i64, limits, false) {
            Ok(page) if !page.records.is_empty() => {
                all.extend(page.records.iter().map(|r| r.value.get().unwrap().to_vec()));
            }
            Ok(_) => return all,
            Err(e) if e.is(Kind::Empty) => return all,
            Err(e) => panic!("{e}"),
        }
    }
}

/// The version in each segment's header, in the order of their names.
fn versions(dir: &Path) -> Vec<u16> {
    let mut names: Vec<_> = std::fs::read_dir(dir.join("segments"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("seg-") && n.ends_with(".log"))
        .collect();
    names.sort();
    names
        .iter()
        .map(|name| {
            let b = std::fs::read(dir.join("segments").join(name)).unwrap();
            u16::from_le_bytes([b[8], b[9]])
        })
        .collect()
}

/// What a node opened anew over `dir` must give back: every record, the group's place and state, and an ID that
/// is already there answered with its own record, also from a sealed segment.
fn check_reopened(dir: &Path, records: i64, committed: i64) -> Arc<Node> {
    let n = open(dir);
    let all = read_all(&n);
    assert_eq!(all.len() as i64, records);
    for (i, v) in all.iter().enumerate() {
        assert!(*v == value(i as i64), "record {i} differs after the restart");
    }
    let ctx = Context::background();
    let pos = n.position(&ctx, &events(), "g").unwrap();
    assert_eq!((pos.next, pos.state.as_deref()), (committed, Some(&b"state"[..])));
    for i in [0, records / 2, records - 1] {
        assert_eq!(
            n.publish(&ctx, "events", message(i)).unwrap().offset,
            i,
            "ID of record {i}"
        );
    }
    n
}

#[test]
fn a_store_over_several_segments_gives_back_everything_after_a_cold_start_in_both_formats() {
    testing::limit();
    let ctx = Context::background();

    // Version 3, made before version 4 is asked for.
    std::env::remove_var("DOSTOEVSKY_SEGMENT_FORMAT");
    let old = scratch("v3");
    let n = open(&old);
    publish(&n, 0, RECORDS);
    n.commit_batch(&ctx, &events(), "g", 0, 150, Some(b"state")).unwrap();
    n.close().unwrap();
    drop(n);
    let made = versions(&old);
    assert!(made.len() >= 4, "three sealed segments at least: {made:?}");
    assert!(made.iter().all(|v| *v == 3), "{made:?}");

    // Opened with version 4 asked for: it stays version 3, gives back everything, and takes more.
    std::env::set_var("DOSTOEVSKY_SEGMENT_FORMAT", "4");
    let n = check_reopened(&old, RECORDS, 150);
    publish(&n, RECORDS, RECORDS + 20);
    n.close().unwrap();
    drop(n);
    assert!(!old.join("segments").join("FORMAT").exists());
    assert!(versions(&old).iter().all(|v| *v == 3));
    check_reopened(&old, RECORDS + 20, 150).close().unwrap();

    // Version 4: made with it asked for, then started cold twice.
    let new = scratch("v4");
    let n = open(&new);
    publish(&n, 0, RECORDS);
    n.commit_batch(&ctx, &events(), "g", 0, 150, Some(b"state")).unwrap();
    n.close().unwrap();
    drop(n);
    assert!(new.join("segments").join("FORMAT").exists());
    let made = versions(&new);
    assert!(made.len() >= 4, "three sealed segments at least: {made:?}");
    assert!(made.iter().all(|v| *v == 4), "{made:?}");
    let n = check_reopened(&new, RECORDS, 150);
    publish(&n, RECORDS, RECORDS + 20);
    n.close().unwrap();
    drop(n);
    check_reopened(&new, RECORDS + 20, 150).close().unwrap();

    std::env::remove_var("DOSTOEVSKY_SEGMENT_FORMAT");
    for dir in [old, new] {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
