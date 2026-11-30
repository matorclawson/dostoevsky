//! A segmented store another program wrote can hold a key that is not valid UTF-8. Go carries the bytes in a
//! string, and its JSON encoder writes one replacement character for each invalid byte; an export must do the same.

use dostoevsky_core::batch::Limits;
use dostoevsky_core::node::{Config, Context, Message, Node, Partition};
use dostoevsky_format::frame3::{append_record3, parse_record3, read_frame3, Record3};
use dostoevsky_format::gobind::Slice;
use std::path::{Path, PathBuf};

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch() -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-foreign-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

fn keys(n: &Node) -> Vec<String> {
    let limits = Limits {
        records: 10,
        bytes: 1000,
    };
    let page = n
        .read_batch(&Context::background(), &Partition::new("events", 0), 0, limits, false)
        .unwrap();
    page.records.into_iter().map(|r| r.key).collect()
}

/// Rewrites the record whose key is `from` with the key `to`, of the same length, in the segment file `path`.
fn rekey(path: &Path, from: &[u8], to: &[u8]) {
    let mut file = std::fs::read(path).unwrap();
    for start in 0..file.len() {
        let Ok((_, body, size)) = read_frame3(&file[start..]) else {
            continue;
        };
        let Ok(r) = parse_record3(body) else { continue };
        if r.key != from {
            continue;
        }
        let mut frame = Vec::new();
        append_record3(&mut frame, &Record3 { key: to, ..r }).unwrap();
        assert_eq!(frame.len(), size);
        file.splice(start..start + size, frame);
        std::fs::write(path, file).unwrap();
        return;
    }
    panic!("no record has that key");
}

#[test]
fn an_export_writes_one_replacement_for_each_invalid_byte() {
    let top = own_scratch();
    let ctx = Context::background();
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    let store = top.join("store");
    let n = Node::open_segmented(&store, &config).unwrap();
    for (key, value) in [("abcd", "first"), ("wxyz", "second"), ("plain", "third")] {
        let message = Message {
            key: key.into(),
            value: Some(value.as_bytes().to_vec()),
            id: String::new(),
        };
        n.publish(&ctx, "events", message).unwrap();
    }
    n.close().unwrap();
    // The first two bytes of a three-byte character, then the first three of a four-byte one: sequences cut short.
    let segment = store.join("segments").join("seg-0000000000000001.log");
    rekey(&segment, b"abcd", b"\xe2\x82cd");
    rekey(&segment, b"wxyz", b"\xf0\x9f\x98z");

    let n = Node::open_segmented(&store, &config).unwrap();
    let want = ["\u{fffd}\u{fffd}cd", "\u{fffd}\u{fffd}\u{fffd}z", "plain"];
    assert_eq!(keys(&n), want);
    let copy = top.join("copy");
    n.backup(&ctx, &copy).unwrap();
    n.close().unwrap();

    let journal = std::fs::read(copy.join("journal.v1")).unwrap();
    let holds = |text: &[u8]| journal.windows(text.len()).any(|w| w == text);
    assert!(holds(b"\"Key\":\"\xef\xbf\xbd\xef\xbf\xbdcd\""));
    assert!(holds(b"\"Key\":\"\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbdz\""));
    let n = Node::open(&copy, &config).unwrap();
    assert_eq!(keys(&n), want);
    n.close().unwrap();
    std::fs::remove_dir_all(&top).unwrap();
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

/// Replays `rust/testdata/foreign-text-go.txt`: stores whose keys and IDs are not valid UTF-8, each with the
/// journal Go's `Backup` exports from it. Rust must export the same bytes.
#[test]
fn an_export_from_a_foreign_store_is_go_s() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/foreign-text-go.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let top = own_scratch();
    let ctx = Context::background();
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    let mut rows = 0;
    for (row, line) in text.lines().filter(|l| !l.starts_with('#')).enumerate() {
        let f: Vec<&str> = line.split(' ').collect();
        assert_eq!(f[0], "X", "row {row}");
        let store = top.join(format!("store-{row}"));
        for file in f[1].split(';') {
            let (name, bytes) = file.split_once(':').unwrap();
            let path = store.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, unhex(bytes)).unwrap();
        }
        let n = Node::open_segmented(&store, &config).unwrap();
        let copy = top.join(format!("copy-{row}"));
        n.backup(&ctx, &copy).unwrap();
        n.close().unwrap();
        let want = unhex(f[2].strip_prefix('-').and_then(|h| h.strip_suffix('-')).unwrap());
        let got = std::fs::read(copy.join("journal.v1")).unwrap();
        assert!(
            got == want,
            "row {row}:\n rust {}\n go   {}",
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(&want)
        );
        rows += 1;
    }
    std::fs::remove_dir_all(&top).unwrap();
    println!("{rows} exports, each the bytes of its row");
    assert!(rows >= 8);
}
