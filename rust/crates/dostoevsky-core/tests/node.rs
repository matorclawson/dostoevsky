//! The node through its public interface, for both storage formats. What the node writes and answers is compared
//! with Go's by the differential runner and the conformance cases; these tests cover what one driver process
//! sending one request at a time cannot reach: callers in parallel, readers that wait, a context that ends, the
//! size cap, and a step that fails where a test's point stands.

#[path = "../src/testing.rs"]
mod testing;

use dostoevsky_core::batch::Limits;
use dostoevsky_core::errors::Kind;
use dostoevsky_core::node::{Config, Context, Message, Node, Partition};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_core::seam;
use dostoevsky_core::stream::{fold, pipe, StateCodec};
use dostoevsky_format::gobind::Slice;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// The test seam belongs to the process, so the tests take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-node-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn config(topics: &[(&str, i64)]) -> Config {
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    Config {
        node: "a".into(),
        nodes,
        topics: Some(topics.iter().map(|(t, n)| (t.to_string(), *n)).collect()),
    }
}

fn open(dir: &Path, segmented: bool) -> Arc<Node> {
    let c = config(&[("events", 1), ("out", 1)]);
    if segmented {
        Node::open_segmented(dir, &c).unwrap()
    } else {
        Node::open(dir, &c).unwrap()
    }
}

fn message(value: &str, id: &str) -> Message {
    Message {
        key: String::new(),
        value: Some(value.as_bytes().to_vec()),
        id: id.to_string(),
    }
}

fn events() -> Partition {
    Partition::new("events", 0)
}

fn values(n: &Node, start: i64) -> Vec<String> {
    let limits = Limits {
        records: 10_000,
        bytes: 1 << 30,
    };
    match n.read_batch(&Context::background(), &events(), start, limits, false) {
        Ok(page) => page
            .records
            .iter()
            .map(|r| String::from_utf8(r.value.get().unwrap().to_vec()).unwrap())
            .collect(),
        Err(e) if e.is(Kind::Empty) => Vec::new(),
        Err(e) => panic!("{e}"),
    }
}

const FORMATS: [(bool, &str); 2] = [(false, "legacy"), (true, "segmented")];

#[test]
fn callers_in_parallel_each_get_their_own_offset() {
    let _turn = turn();
    testing::limit();
    for (segmented, name) in FORMATS {
        let dir = scratch(&format!("parallel-{name}"));
        let n = open(&dir, segmented);
        let (threads, each) = (8, 40);
        std::thread::scope(|s| {
            for t in 0..threads {
                let n = n.clone();
                s.spawn(move || {
                    for i in 0..each {
                        let m = message(&format!("{t}/{i}"), &format!("id-{t}-{i}"));
                        let r = n.publish(&Context::background(), "events", m.clone()).unwrap();
                        // The same ID again is the same record, whoever asks.
                        let again = n.publish(&Context::background(), "events", m).unwrap();
                        assert_eq!((again.offset, again.time), (r.offset, r.time), "{name}");
                    }
                });
            }
        });
        let all = values(&n, 0);
        assert_eq!(all.len(), threads * each, "{name}");
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), threads * each, "{name}: every record once");
        // A caller's own records keep their order.
        for t in 0..threads {
            let mine: Vec<&String> = all.iter().filter(|v| v.starts_with(&format!("{t}/"))).collect();
            let want: Vec<String> = (0..each).map(|i| format!("{t}/{i}")).collect();
            assert_eq!(mine, want.iter().collect::<Vec<_>>(), "{name}");
        }
        let (groups, calls) = n.publish_attempts();
        assert_eq!(calls as usize, 2 * threads * each, "{name}: every call is counted once");
        assert!(
            groups >= 1 && groups <= calls,
            "{name}: {groups} writes for {calls} calls"
        );
        n.close().unwrap();
        // Opened again, the store holds the same records in the same order.
        let n = open(&dir, segmented);
        assert_eq!(values(&n, 0), all, "{name}");
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_reader_waits_for_its_record_and_for_nothing_else() {
    let _turn = turn();
    testing::limit();
    for (segmented, name) in FORMATS {
        let dir = scratch(&format!("wait-{name}"));
        let n = open(&dir, segmented);
        let ctx = Context::background();
        // A record that arrives wakes the reader that waits for it.
        std::thread::scope(|s| {
            let reader = s.spawn(|| n.read(&Context::background(), &events(), 1, true));
            let waiter = s.spawn(|| n.wait_for(&Context::background(), &events(), 1));
            let pager = s.spawn(|| {
                let limits = Limits { records: 5, bytes: 100 };
                n.read_batch(&Context::background(), &events(), 0, limits, true)
            });
            std::thread::sleep(Duration::from_millis(30));
            n.publish(&ctx, "events", message("first", "")).unwrap();
            assert!(!reader.is_finished(), "{name}: offset 1 is not there yet");
            n.publish(&ctx, "events", message("second", "")).unwrap();
            assert_eq!(
                reader.join().unwrap().unwrap().value.get(),
                Some(&b"second"[..]),
                "{name}"
            );
            waiter.join().unwrap().unwrap();
            assert!(!pager.join().unwrap().unwrap().records.is_empty(), "{name}");
        });
        // A context that ends, ends the wait.
        let timed = n.read(&Context::with_timeout(Duration::from_millis(20)), &events(), 9, true);
        assert_eq!(timed.unwrap_err().message(), "context deadline exceeded", "{name}");
        let (cancellable, cancel) = Context::with_cancel();
        std::thread::scope(|s| {
            let reader = s.spawn(|| n.read(&cancellable, &events(), 9, true));
            std::thread::sleep(Duration::from_millis(20));
            cancel.cancel();
            assert_eq!(
                reader.join().unwrap().unwrap_err().message(),
                "context canceled",
                "{name}"
            );
        });
        // A context that has ended refuses the call before anything is written.
        assert!(n.publish(&cancellable, "events", message("late", "")).is_err());
        assert!(n.commit(&cancellable, &events(), "g", 0, None).is_err());
        assert_eq!(values(&n, 0), ["first", "second"], "{name}");
        // Without waiting, the end of the log is an error of its own.
        assert!(n.read(&ctx, &events(), 9, false).unwrap_err().is(Kind::Empty));
        // Closing wakes a reader, which is told the node is closed.
        std::thread::scope(|s| {
            let reader = s.spawn(|| n.read(&Context::background(), &events(), 9, true));
            std::thread::sleep(Duration::from_millis(20));
            n.close().unwrap();
            assert!(reader.join().unwrap().unwrap_err().is(Kind::Closed), "{name}");
        });
        n.close().unwrap();
        for refused in [
            n.publish(&ctx, "events", message("x", "")).err(),
            n.read(&ctx, &events(), 0, false).err(),
            n.position(&ctx, &events(), "g").err(),
            n.commit(&ctx, &events(), "g", 0, None).err(),
            n.retain(&ctx, &BTreeMap::new()).err(),
            n.set_journal_cap(1).err(),
            n.publish_batch(&ctx, &[Publication::default()]).err(),
        ] {
            assert!(refused.unwrap().is(Kind::Closed), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_cap_refuses_publishes_first_and_commits_after_a_reserve() {
    let _turn = turn();
    testing::limit();
    for (segmented, name) in FORMATS {
        let dir = scratch(&format!("cap-{name}"));
        let n = open(&dir, segmented);
        let ctx = Context::background();
        n.publish(&ctx, "events", message("kept", "")).unwrap();
        let size = n.journal_size();
        assert!(size > 0, "{name}");
        assert!(n.set_journal_cap(-1).unwrap_err().is(Kind::Invalid));
        n.set_journal_cap(size).unwrap();
        let full = n.publish(&ctx, "events", message("too much", "")).unwrap_err();
        assert!(full.is(Kind::JournalFull) && full.is(Kind::Limit), "{name}");
        assert_eq!(full.code(), "journal_full");
        let batch = [Publication {
            topic: "events".into(),
            message: message("too much", ""),
        }];
        assert!(
            n.publish_batch(&ctx, &batch).unwrap_err().is(Kind::JournalFull),
            "{name}"
        );
        // A refused publish to a partition that has nothing leaves nothing behind.
        assert!(n
            .publish(&ctx, "out", message("x", ""))
            .unwrap_err()
            .is(Kind::JournalFull));
        assert!(n
            .read(&ctx, &Partition::new("out", 0), 0, false)
            .unwrap_err()
            .is(Kind::Empty));
        assert_eq!(n.journal_size(), size, "{name}: a refused write adds nothing");
        // Commits have a reserve above the cap, so that retention can make room.
        n.commit(&ctx, &events(), "g", 0, Some(b"state")).unwrap();
        assert!(n.journal_size() > size, "{name}");
        // The cap is the node's, not the directory's: opened again there is none.
        n.set_journal_cap(0).unwrap();
        n.publish(&ctx, "events", message("room again", "")).unwrap();
        n.close().unwrap();
        let after = n.journal_size();
        let n = open(&dir, segmented);
        assert_eq!(n.journal_size(), after, "{name}: the size survives closing and opening");
        assert_eq!(values(&n, 0), ["kept", "room again"], "{name}");
        assert_eq!(n.position(&ctx, &events(), "g").unwrap().next, 1);
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// How many entries of the segment directory are segments.
fn segments(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("segments"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".log"))
        .collect();
    names.sort();
    names
}

fn floor(at: i64) -> BTreeMap<Partition, i64> {
    BTreeMap::from([(events(), at)])
}

#[test]
fn segmented_retention_retires_only_what_every_reader_is_past() {
    let _turn = turn();
    testing::limit();
    let dir = scratch("retire");
    let n = open(&dir, true);
    let ctx = Context::background();
    for i in 0..6 {
        n.publish(&ctx, "events", message(&format!("r{i}"), &format!("id{i}")))
            .unwrap();
    }
    n.commit_batch(&ctx, &events(), "g", 0, 4, None).unwrap();
    // A floor no group has reached is refused, and so is one beyond the end or below the floor there is.
    assert!(n.retain(&ctx, &floor(5)).unwrap_err().is(Kind::Conflict));
    assert!(n.retain(&ctx, &floor(7)).unwrap_err().is(Kind::Invalid));
    assert_eq!(segments(&dir).len(), 1);
    // A floor inside the first segment starts a new segment and keeps the first: records above the floor are
    // still in it.
    n.retain(&ctx, &floor(2)).unwrap();
    assert_eq!(segments(&dir).len(), 2, "the first segment still holds offsets 2 to 5");
    assert!(n.read(&ctx, &events(), 1, false).unwrap_err().is(Kind::Expired));
    assert_eq!(
        values(&n, 2),
        ["r2", "r3", "r4", "r5"],
        "a page read across the sealed segment"
    );
    assert!(
        n.retain(&ctx, &floor(1)).unwrap_err().is(Kind::Invalid),
        "a floor does not fall"
    );
    // An ID below the floor has expired with its record; one above it is still the same record.
    assert_eq!(n.publish(&ctx, "events", message("r5", "id5")).unwrap().offset, 5);
    assert!(n
        .publish(&ctx, "events", message("other", "id5"))
        .unwrap_err()
        .is(Kind::Conflict));
    assert_eq!(n.publish(&ctx, "events", message("r0 again", "id0")).unwrap().offset, 6);
    // Once every group is past everything in the first two segments, they go.
    n.commit_batch(&ctx, &events(), "g", 4, 7, None).unwrap();
    n.retain(&ctx, &floor(7)).unwrap();
    assert_eq!(segments(&dir), ["seg-0000000000000003.log"]);
    assert!(n.read(&ctx, &events(), 6, false).unwrap_err().is(Kind::Expired));
    // The journal's size is the data it holds. A segment that grows is that long; one made at its full length
    // has zeros from there to its two mark blocks.
    let size = n.journal_size();
    let file = std::fs::read(dir.join("segments").join("seg-0000000000000003.log")).unwrap();
    if file.len() as i64 != size {
        assert!(std::env::var_os("DOSTOEVSKY_SEGMENT_FORMAT").is_some_and(|v| v == "4"));
        let zeros = &file[size as usize..file.len() - 2 * 4096];
        assert!(zeros.len() > 4096 && zeros.iter().all(|b| *b == 0));
    }
    n.close().unwrap();
    // Retention on a store that was opened again: the journal file holds only the format marker.
    let n = open(&dir, true);
    assert_eq!(n.journal_size(), size);
    n.publish(&ctx, "events", message("r7", "")).unwrap();
    n.commit(&ctx, &events(), "g", 7, None).unwrap();
    n.retain(&ctx, &floor(8)).unwrap();
    assert!(values(&n, 8).is_empty());
    assert!(n.prepare_id_filters(&ctx).is_ok() && n.enable_index_admission());
    n.close().unwrap();
    let legacy = scratch("retire-legacy");
    let n = open(&legacy, false);
    assert!(!n.enable_index_admission());
    assert!(n.prepare_id_filters(&ctx).unwrap_err().is(Kind::Invalid));
    n.close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&legacy);
}

/// Arms a point to fail on a later pass, runs `step`, and reports whether the point was reached.
fn failing_at<T>(point: &str, skip: i64, step: impl FnOnce() -> T) -> (T, bool) {
    seam::arm(point, false, skip).unwrap();
    let out = step();
    (out, seam::disarm())
}

#[test]
fn a_failed_range_publication_or_directory_sync_stops_the_store_until_it_is_opened_again() {
    let _turn = turn();
    testing::limit();
    // The point before the new range file replaces the old one, and the directory sync after the replacement,
    // which is the first the named point counts in a retention: creating the new segment syncs the directory
    // outside the point.
    for (point, skip) in [("range.publish", 0), ("dirsync", 0)] {
        let dir = scratch(&format!("fail-{}", point.replace('.', "-")));
        let n = open(&dir, true);
        let ctx = Context::background();
        for i in 0..4 {
            n.publish(&ctx, "events", message(&format!("r{i}"), "")).unwrap();
        }
        n.commit_batch(&ctx, &events(), "g", 0, 4, None).unwrap();
        let (refused, reached) = failing_at(point, skip, || n.retain(&ctx, &floor(2)));
        assert!(reached, "{point}");
        let refused = refused.unwrap_err();
        assert!(refused.message().contains("injected failure"), "{point}: {refused}");
        // Nothing is written until the store is opened again: not a retry, not a publish, not a commit.
        for again in [
            n.retain(&ctx, &floor(2)).err(),
            n.retain(&ctx, &floor(3)).err(),
            n.publish(&ctx, "events", message("after", "")).err(),
            n.commit_batch(&ctx, &events(), "h", 0, 1, None).err(),
        ] {
            assert_eq!(
                again.unwrap().message(),
                refused.message(),
                "{point}: the same error again"
            );
        }
        // Reading still works.
        assert!(!values(&n, 2).is_empty(), "{point}");
        n.close().unwrap();
        let n = open(&dir, true);
        // The new segment was in place before the step failed, and its checkpoint carries the floor.
        assert!(
            n.read(&ctx, &events(), 1, false).unwrap_err().is(Kind::Expired),
            "{point}"
        );
        assert_eq!(values(&n, 2), ["r2", "r3"], "{point}");
        n.retain(&ctx, &floor(4)).unwrap();
        n.publish(&ctx, "events", message("after", "")).unwrap();
        assert_eq!(values(&n, 4), ["after"], "{point}");
        assert_eq!(
            segments(&dir).len(),
            1,
            "{point}: the segments below the floor are gone"
        );
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
    // The same steps when a segment is retired: the range file moves past it first, and a failure there, or at
    // the directory sync that makes the move durable, leaves the segment's file in place. The last directory
    // sync is the one after the file is removed.
    for (point, skip, kept) in [("range.publish", 1, true), ("dirsync", 1, true), ("dirsync", 2, false)] {
        let dir = scratch(&format!("fail-retire-{}-{skip}", point.replace('.', "-")));
        let n = open(&dir, true);
        let ctx = Context::background();
        for i in 0..4 {
            n.publish(&ctx, "events", message(&format!("r{i}"), "")).unwrap();
        }
        n.commit_batch(&ctx, &events(), "g", 0, 4, None).unwrap();
        let (refused, reached) = failing_at(point, skip, || n.retain(&ctx, &floor(4)));
        assert!(reached && refused.is_err(), "{point}");
        assert_eq!(
            dir.join("segments").join("seg-0000000000000001.log").exists(),
            kept,
            "{point}: the first segment's file"
        );
        assert!(n.publish(&ctx, "events", message("after", "")).is_err(), "{point}");
        n.close().unwrap();
        let n = open(&dir, true);
        n.retain(&ctx, &floor(4)).unwrap();
        assert_eq!(segments(&dir), ["seg-0000000000000002.log"], "{point}");
        n.publish(&ctx, "events", message("after", "")).unwrap();
        assert_eq!(values(&n, 4), ["after"], "{point}");
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_failed_append_stops_a_store_of_either_format() {
    let _turn = turn();
    testing::limit();
    for (segmented, name, point) in [
        (false, "legacy", "journal.sync"),
        (true, "segmented", "segment.sync"),
        (false, "legacy", "journal.write"),
        (true, "segmented", "segment.write"),
    ] {
        let dir = scratch(&format!("append-{name}-{}", point.replace('.', "-")));
        let n = open(&dir, segmented);
        let ctx = Context::background();
        n.publish(&ctx, "events", message("before", "")).unwrap();
        let (refused, reached) = failing_at(point, 0, || n.publish(&ctx, "events", message("lost", "x")));
        assert!(reached && refused.is_err(), "{point}");
        assert!(n.publish(&ctx, "events", message("after", "")).is_err(), "{point}");
        assert!(n.commit(&ctx, &events(), "g", 0, None).is_err(), "{point}");
        assert_eq!(
            values(&n, 0),
            ["before"],
            "{point}: the record that failed is not served"
        );
        n.close().unwrap();
        let n = open(&dir, segmented);
        n.publish(&ctx, "events", message("after", "")).unwrap();
        let held = values(&n, 0);
        // Between the write and the sync the bytes are in the file, and opening finds them.
        let want: &[&str] = if point.ends_with("sync") {
            &["before", "lost", "after"]
        } else {
            &["before", "after"]
        };
        assert_eq!(held, want, "{point}");
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_directory_is_opened_by_one_node_in_one_format_with_one_layout() {
    let _turn = turn();
    testing::limit();
    let dir = scratch("one");
    let n = open(&dir, false);
    let again = Node::open(&dir, &config(&[("events", 1), ("out", 1)])).unwrap_err();
    assert!(again.message().starts_with("lock data directory"), "{again}");
    n.publish(&Context::background(), "events", message("x", "")).unwrap();
    n.close().unwrap();
    let other = Node::open_segmented(&dir, &config(&[("events", 1), ("out", 1)])).unwrap_err();
    assert!(
        other.is(Kind::Invalid),
        "a journal is not made a segmented store by opening it: {other}"
    );
    let resized = Node::open(&dir, &config(&[("events", 2), ("out", 1)])).unwrap_err();
    assert_eq!(resized.message(), "replay at 0: topic events removed or resized");
    for bad in [
        config(&[]),
        config(&[("events", 0)]),
        config(&[("events", 65537)]),
        config(&[("two words", 1)]),
        config(&[("*", 1), ("events", 1)]),
        Config {
            node: "b".into(),
            ..config(&[("events", 1)])
        },
    ] {
        assert!(Node::open(&dir, &bad).unwrap_err().is(Kind::Invalid), "{bad:?}");
    }
    // A journal that 0.2.x wrote is not touched: it needs the upgrade first.
    let old = scratch("old");
    std::fs::create_dir_all(&old).unwrap();
    let payload = br#"{"Fence":0}"#;
    let mut frame = b"DOST0001".to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&dostoevsky_format::crc32c::checksum(payload).to_be_bytes());
    let header_check = dostoevsky_format::crc32c::checksum(&frame);
    frame.extend_from_slice(&header_check.to_be_bytes());
    frame.extend_from_slice(payload);
    std::fs::write(old.join("journal.v1"), &frame).unwrap();
    let refused = Node::open(&old, &config(&[("events", 1)])).unwrap_err();
    assert!(refused.is(Kind::UpgradeRequired), "{refused}");
    assert_eq!(std::fs::read(old.join("journal.v1")).unwrap(), frame);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&old);
}

/// Runs `step` with a context, cancels the context once `group` has committed up to `next`, and returns what
/// the step ended with. No clock decides the outcome: the wait is for the commit, however long it takes.
fn until_committed<T: Send>(n: &Node, group: &str, next: i64, step: impl FnOnce(&Context) -> T + Send) -> T {
    let (ctx, cancel) = Context::with_cancel();
    std::thread::scope(|s| {
        let running = s.spawn(|| step(&ctx));
        let patience = std::time::Instant::now() + Duration::from_secs(120);
        while n.position(&Context::background(), &events(), group).unwrap().next < next {
            assert!(std::time::Instant::now() < patience, "{group} never reached {next}");
            std::thread::sleep(Duration::from_millis(1));
        }
        cancel.cancel();
        running.join().unwrap()
    })
}

#[test]
fn fold_and_pipe_run_until_their_context_ends() {
    let _turn = turn();
    testing::limit();
    for (segmented, name) in FORMATS {
        let dir = scratch(&format!("fold-{name}"));
        let n = open(&dir, segmented);
        let ctx = Context::background();
        for v in ["1", "2", "3"] {
            n.publish(&ctx, "events", message(v, "")).unwrap();
        }
        let add = |ctx: &Context| {
            let codec = StateCodec::<i64> {
                encode: &|s| Ok(s.to_string().into_bytes()),
                decode: &|b| Ok(String::from_utf8_lossy(b).parse().unwrap()),
            };
            let sum = &mut |_: &Context, s: i64, r: &dostoevsky_core::node::Record| {
                Ok(s + String::from_utf8_lossy(r.value.get().unwrap()).parse::<i64>().unwrap())
            };
            fold(ctx, &n, &events(), "sum", 0, codec, sum)
        };
        let ended = until_committed(&n, "sum", 3, add);
        assert_eq!(ended.unwrap_err().message(), "context canceled", "{name}");
        let pos = n.position(&ctx, &events(), "sum").unwrap();
        assert_eq!((pos.next, pos.state.as_deref()), (3, Some(&b"6"[..])), "{name}");
        // Started again it goes on from the state it stored.
        n.publish(&ctx, "events", message("4", "")).unwrap();
        let _ = until_committed(&n, "sum", 4, add);
        assert_eq!(
            n.position(&ctx, &events(), "sum").unwrap().state.as_deref(),
            Some(&b"10"[..]),
            "{name}"
        );
        let double = |ctx: &Context| {
            let twice = &mut |_: &Context, r: &dostoevsky_core::node::Record| {
                Ok((r.key.clone(), r.value.get().map(|v| [v, v].concat())))
            };
            pipe(ctx, &n, &events(), "copy", "out", twice)
        };
        let ended = until_committed(&n, "copy", 4, double);
        assert_eq!(ended.unwrap_err().message(), "context canceled", "{name}");
        let limits = Limits {
            records: 10,
            bytes: 1000,
        };
        let out = n.read_batch(&ctx, &Partition::new("out", 0), 0, limits, false).unwrap();
        let got: Vec<&[u8]> = out.records.iter().map(|r| r.value.get().unwrap()).collect();
        assert_eq!(got, [&b"11"[..], b"22", b"33", b"44"], "{name}");
        assert_eq!(out.records[2].id, "pipe/copy/events/0/2", "{name}");
        let same = pipe(&ctx, &n, &events(), "copy", "events", &mut |_, r| {
            Ok((r.key.clone(), None))
        })
        .unwrap_err();
        assert!(same.is(Kind::Invalid), "{name}");
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn legacy_retention_rewrites_the_journal_and_releases_the_old_file() {
    testing::limit();
    use dostoevsky_core::entry::Entry;
    use dostoevsky_core::journal::encode_frame;
    use std::io::Read;
    let _turn = turn();
    let dir = scratch("rewrite");
    let n = open(&dir, false);
    let ctx = Context::background();
    for i in 0..5 {
        n.publish(&ctx, "events", message(&format!("r{i}"), &format!("id{i}")))
            .unwrap();
    }
    // Three groups, any two of whose states are together larger than one seed frame may be.
    let big = |fill: u8| vec![fill; 1 << 20];
    for (group, fill) in [("a", 1u8), ("b", 2), ("c", 3)] {
        n.commit_batch(&ctx, &events(), group, 0, 3, Some(&big(fill))).unwrap();
    }
    let before = n.journal_size();
    let mut old = std::fs::File::open(dir.join("journal.v1")).unwrap();
    assert!(
        n.retain(&ctx, &floor(4)).unwrap_err().is(Kind::Conflict),
        "no group is past 3"
    );
    n.retain(&ctx, &floor(3)).unwrap();
    assert!(n.journal_size() < before && n.journal_size() > 3 << 20);
    assert_eq!(
        n.journal_size(),
        std::fs::metadata(dir.join("journal.v1")).unwrap().len() as i64
    );
    // The file that was the journal is one fence frame now, for a process that still holds it open.
    let fence = Entry {
        fence: 1,
        ..Default::default()
    };
    let mut left = Vec::new();
    old.read_to_end(&mut left).unwrap();
    assert_eq!(left, encode_frame(&fence).unwrap());
    let rewritten = std::fs::read(dir.join("journal.v1")).unwrap();
    let seeds = rewritten.windows(8).filter(|w| w == b"{\"Seed\":").count();
    assert_eq!(
        seeds, 3,
        "no two states of a mebibyte fit one seed frame, so each group has its own"
    );
    // Nothing is left beside the journal and its lock.
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["journal.lock", "journal.v1"]);
    let check = |n: &Arc<Node>| {
        assert!(n.read(&ctx, &events(), 2, false).unwrap_err().is(Kind::Expired));
        assert_eq!(values(n, 3), ["r3", "r4"]);
        for (group, fill) in [("a", 1u8), ("b", 2), ("c", 3)] {
            let pos = n.position(&ctx, &events(), group).unwrap();
            assert_eq!((pos.next, pos.state), (3, Some(big(fill))), "{group}");
        }
        // An ID below the floor has gone with its record; one above it still names its record.
        assert_eq!(n.publish(&ctx, "events", message("r4", "id4")).unwrap().offset, 4);
    };
    check(&n);
    n.close().unwrap();
    // Opened again: the groups, which went into three seed frames of the same floor, are all there.
    let n = open(&dir, false);
    check(&n);
    assert_eq!(n.publish(&ctx, "events", message("r0 again", "id0")).unwrap().offset, 5);
    // A journal that begins with seeds is rewritten in turn, and the floor may stay where it is.
    n.retain(&ctx, &floor(3)).unwrap();
    n.retain(&ctx, &BTreeMap::new()).unwrap();
    assert_eq!(values(&n, 3), ["r3", "r4", "r0 again"]);
    n.close().unwrap();
    let n = open(&dir, false);
    assert_eq!(values(&n, 3), ["r3", "r4", "r0 again"]);
    n.close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retention_writes_back_a_time_at_the_year_edge_in_the_zone_it_was_read_with() {
    testing::limit();
    use dostoevsky_core::entry::Entry;
    use dostoevsky_core::journal::encode_frame;
    let _turn = turn();
    // A journal another program wrote: its manifest, and two records whose times are in year -1 and in year
    // 10000 once moved to UTC. Neither can be written in UTC.
    for (text, name) in [
        ("0000-01-01T00:00:00+00:01", "first"),
        ("9999-12-31T23:59:59.5-01:00", "last"),
    ] {
        let dir = scratch(&format!("edge-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = Entry {
            config: Some(config(&[("events", 1), ("out", 1)])),
            ..Default::default()
        };
        let frame = |payload: &[u8]| {
            let mut f = b"DOST0002".to_vec();
            f.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            f.extend_from_slice(&dostoevsky_format::crc32c::checksum(payload).to_be_bytes());
            let header = dostoevsky_format::crc32c::checksum(&f);
            f.extend_from_slice(&header.to_be_bytes());
            f.extend_from_slice(payload);
            f
        };
        let record = |offset: i64, time: &str| {
            frame(
                format!(
                    r#"{{"Record":{{"Topic":"events","Number":0,"Key":"","Value":"eA==","ID":"","Offset":{offset},"Time":"{time}"}}}}"#
                )
                .as_bytes(),
            )
        };
        let mut journal = encode_frame(&manifest).unwrap();
        journal.extend(record(0, "2026-11-29T10:00:00+05:00"));
        journal.extend(record(1, text));
        std::fs::write(dir.join("journal.v1"), &journal).unwrap();
        let n = open(&dir, false);
        let ctx = Context::background();
        let read = n.read(&ctx, &events(), 1, false).unwrap();
        assert_ne!(read.zone, 0, "{name}: the zone is kept");
        assert_eq!(
            n.read(&ctx, &events(), 0, false).unwrap().zone,
            0,
            "any other time is held in UTC"
        );
        n.retain(&ctx, &floor(0)).unwrap();
        let rewritten = String::from_utf8(std::fs::read(dir.join("journal.v1")).unwrap())
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        assert!(
            rewritten.contains(&format!(r#""Time":"{text}""#)),
            "{name}: {rewritten}"
        );
        assert!(
            rewritten.contains(r#""Time":"2026-11-29T05:00:00Z""#),
            "{name}: an ordinary time goes to UTC"
        );
        assert_eq!(n.read(&ctx, &events(), 1, false).unwrap(), read, "{name}");
        n.close().unwrap();
        let n = open(&dir, false);
        assert_eq!(
            n.read(&ctx, &events(), 1, false).unwrap(),
            read,
            "{name}: and the journal opens again"
        );
        n.close().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The names in a directory, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_backup_is_whole_or_absent_and_a_damaged_segment_is_found() {
    let _turn = turn();
    testing::limit();
    let ctx = Context::background();
    for (segmented, name) in FORMATS {
        let top = scratch(&format!("backup-{name}"));
        std::fs::create_dir_all(&top).unwrap();
        let dir = top.join("store");
        let n = open(&dir, segmented);
        for i in 0..4 {
            n.publish(&ctx, "events", message(&format!("r{i}"), &format!("id{i}")))
                .unwrap();
        }
        n.commit_batch(&ctx, &events(), "g", 0, 2, Some(b"two")).unwrap();
        // A step that fails before the rename leaves nothing beside the store, not even the hidden directory.
        for point in ["backup.write", "dirsync", "backup.rename"] {
            let (refused, reached) = failing_at(point, 0, || n.backup(&ctx, &top.join("copy")));
            assert!(reached && refused.is_err(), "{name} {point}");
            assert_eq!(names(&top), ["store"], "{name} {point}");
        }
        // One that fails after it leaves a complete backup, and says that it may not be durable.
        let (late, reached) = failing_at("backup.syncparent", 0, || n.backup(&ctx, &top.join("copy")));
        assert!(reached && late.unwrap_err().is(Kind::BackupNotDurable), "{name}");
        assert_eq!(names(&top), ["copy", "store"], "{name}");
        assert_eq!(names(&top.join("copy")), ["journal.v1"], "{name}");
        let taken = n.backup(&ctx, &top.join("copy")).unwrap_err();
        assert!(taken.is(Kind::Exists), "{name}: {taken}");
        // A link at the destination counts as something there, wherever it points.
        std::os::unix::fs::symlink(top.join("nowhere"), top.join("link")).unwrap();
        assert!(
            n.backup(&ctx, &top.join("link")).unwrap_err().is(Kind::Exists),
            "{name}"
        );
        // The backup is a legacy journal, whichever format it was taken from, and holds what the store holds.
        let copy = open(&top.join("copy"), false);
        assert_eq!(values(&copy, 0), ["r0", "r1", "r2", "r3"], "{name}");
        let pos = copy.position(&ctx, &events(), "g").unwrap();
        assert_eq!((pos.next, pos.state.as_deref()), (2, Some(&b"two"[..])), "{name}");
        assert_eq!(
            copy.publish(&ctx, "events", message("r3", "id3")).unwrap().offset,
            3,
            "{name}"
        );
        assert!(
            copy.verify_segments(&ctx).unwrap_err().is(Kind::Invalid),
            "{name}: a journal has no segments"
        );
        // Migrated, it is a segmented store with the same records, floors and groups.
        copy.retain(&ctx, &floor(1)).unwrap();
        copy.migrate_segmented(&ctx, &top.join("moved")).unwrap();
        assert!(copy
            .migrate_segmented(&ctx, &top.join("moved"))
            .unwrap_err()
            .is(Kind::Exists));
        copy.close().unwrap();
        let moved = open(&top.join("moved"), true);
        moved.verify_segments(&ctx).unwrap();
        assert!(
            moved.read(&ctx, &events(), 0, false).unwrap_err().is(Kind::Expired),
            "{name}"
        );
        assert_eq!(values(&moved, 1), ["r1", "r2", "r3"], "{name}");
        assert_eq!(moved.position(&ctx, &events(), "g").unwrap().next, 2, "{name}");
        assert_eq!(
            moved.publish(&ctx, "events", message("r2", "id2")).unwrap().offset,
            2,
            "{name}"
        );
        assert!(moved
            .migrate_segmented(&ctx, &top.join("again"))
            .unwrap_err()
            .is(Kind::Invalid));
        moved.close().unwrap();
        n.close().unwrap();
        for closed in [
            n.backup(&ctx, &top.join("late")),
            n.verify_segments(&ctx),
            n.migrate_segmented(&ctx, &top.join("late")),
        ] {
            assert!(closed.unwrap_err().is(Kind::Closed), "{name}");
        }
        let _ = std::fs::remove_dir_all(&top);
    }
    // A sealed segment with one byte changed in a record: the store opens, since opening reads only the active
    // segment in full, and verification finds it. A backup of it is refused and leaves nothing.
    let top = scratch("verify");
    std::fs::create_dir_all(&top).unwrap();
    let dir = top.join("store");
    let n = open(&dir, true);
    for i in 0..4 {
        n.publish(&ctx, "events", message(&format!("record number {i}"), ""))
            .unwrap();
    }
    n.commit_batch(&ctx, &events(), "g", 0, 1, None).unwrap();
    n.retain(&ctx, &floor(1)).unwrap();
    n.verify_segments(&ctx).unwrap();
    n.close().unwrap();
    let sealed = dir.join("segments").join("seg-0000000000000001.log");
    let mut bytes = std::fs::read(&sealed).unwrap();
    let at = bytes.windows(15).position(|w| w == b"record number 2").unwrap() + 14;
    bytes[at] ^= 1;
    std::fs::write(&sealed, &bytes).unwrap();
    let n = open(&dir, true);
    let found = n.verify_segments(&ctx).unwrap_err();
    assert!(found.is(Kind::CorruptLog), "{found}");
    assert!(n.backup(&ctx, &top.join("copy")).unwrap_err().is(Kind::CorruptLog));
    assert_eq!(names(&top), ["store"]);
    n.close().unwrap();
    let _ = std::fs::remove_dir_all(&top);
}
