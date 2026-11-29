//! Replays `rust/testdata/retention-go.txt`: journals another program might have written, each with the floors of
//! one retention and the journal Go leaves after it. Rust must leave the same bytes.

use dostoevsky_core::node::{Config, Context, Node, Partition};
use dostoevsky_format::gobind::Slice;
use std::collections::BTreeMap;

fn unhex(field: &str) -> Vec<u8> {
    let hex = field
        .strip_prefix('-')
        .and_then(|f| f.strip_suffix('-'))
        .expect("a hex field");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn legacy_retention_writes_the_journal_go_writes() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/retention-go.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".into(), 1), ("out".into(), 2)]),
    };
    let ctx = Context::background();
    let (mut rows, mut zoned, mut moved) = (0, 0, 0);
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        assert_eq!(f.len(), 3, "{line}");
        let (before, after) = (unhex(f[0]), unhex(f[2]));
        let floors: BTreeMap<Partition, i64> = f[1]
            .split(',')
            .filter(|p| *p != "none")
            .map(|p| {
                let (name, floor) = p.split_once('=').unwrap();
                let (topic, number) = name.split_once('/').unwrap();
                (Partition::new(topic, number.parse().unwrap()), floor.parse().unwrap())
            })
            .collect();
        let dir = std::env::temp_dir().join(format!("dostoevsky-retention-row-{rows}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let journal = dir.join("journal.v1");
        std::fs::write(&journal, &before).unwrap();
        let n = Node::open(&dir, &config).unwrap();
        assert_eq!(
            std::fs::read(&journal).unwrap(),
            before,
            "row {rows}: opening writes nothing"
        );
        n.retain(&ctx, &floors).unwrap();
        n.close().unwrap();
        let got = std::fs::read(&journal).unwrap();
        assert!(
            got == after,
            "row {rows}, floors {}:\n  go   {}\n  rust {}",
            f[1],
            String::from_utf8_lossy(&after),
            String::from_utf8_lossy(&got)
        );
        // What was written back opens again and is rewritten to itself: nothing is left to move.
        let n = Node::open(&dir, &config).unwrap();
        n.retain(&ctx, &BTreeMap::new()).unwrap();
        n.close().unwrap();
        let again = std::fs::read(&journal).unwrap();
        let fence = again.len() - after.len();
        assert_eq!(
            &again[..after.len()],
            &after[..],
            "row {rows}: a second retention changes nothing"
        );
        assert!(
            fence == 0 || fence == 31,
            "row {rows}: {fence} bytes more than a fence frame"
        );
        let written = String::from_utf8_lossy(&after);
        zoned +=
            usize::from(written.contains("+00:01\"") || written.contains("-01:00\"") || written.contains("+23:59\""));
        moved += usize::from(written.contains("\"Time\":\"2026-11-29T05:00:00Z\""));
        rows += 1;
        let _ = std::fs::remove_dir_all(&dir);
    }
    println!("{rows} retentions; {zoned} journals keep a zone at a year's edge, {moved} have a time moved to UTC");
    assert!(rows >= 34 && zoned >= 20 && moved >= 10, "{rows} {zoned} {moved}");
}
