#[path = "../../../tests/support/temp_dir.rs"]
mod temp_dir;
use dostoevsky_core::errors::Kind;
use dostoevsky_format::sha256;
use dostoevsky_memory::{open, put, snapshot, visit_snapshot, SnapshotPin};
use temp_dir::TempDir;

#[test]
fn pins_read_only_the_matching_prefix() {
    let dir = TempDir::new("snapshot-prefix");
    let node = open(&dir.0.join("store")).unwrap();
    let empty = snapshot(&node).unwrap();
    let file = dir.0.join("source");
    std::fs::write(&file, b"A").unwrap();
    let hash = sha256::hex(&sha256::digest(b"A"));
    let id = format!("p/s/key/r/{hash}");
    put(&node, &id, &hash, &file, 1, "a").unwrap();
    let first = snapshot(&node).unwrap();
    put(&node, &id, &hash, &file, 2, "b").unwrap();
    for (token, count) in [(&empty, 0), (&first, 1)] {
        let mut visited = 0;
        let pin = SnapshotPin::parse(token).unwrap();
        assert_eq!(
            visit_snapshot(&node, Some(&pin), |_, _, _, _| visited += 1).unwrap(),
            *token
        );
        assert_eq!(visited, count);
    }
    let wrong = format!("1:{}", "0".repeat(64));
    let ahead = format!("3:{}", "0".repeat(64));
    let check = |token| visit_snapshot(&node, Some(&SnapshotPin::parse(token).unwrap()), |_, _, _, _| {});
    assert!(check(&wrong).unwrap_err().is(Kind::Invalid));
    assert_eq!(check(&ahead).unwrap_err().message(), "snapshot not reached");
    for bad in [
        "1",
        "1:",
        &format!("01:{hash}"),
        &format!("+1:{hash}"),
        &format!("1:{}", "A".repeat(64)),
    ] {
        assert!(SnapshotPin::parse(bad).is_err());
    }
    node.close().unwrap();
}

#[test]
fn catalog_selects_highest_order_per_key_at_the_verified_pin() {
    use dostoevsky_memory::catalog_view;
    let dir = TempDir::new("catalog-view");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |key: &str, rev: &str, order, bytes: &[u8]| {
        std::fs::write(&file, bytes).unwrap();
        let hash = sha256::hex(&sha256::digest(bytes));
        let id = format!("p/s/{key}/{rev}/{hash}");
        put(&node, &id, &hash, &file, order, rev).unwrap();
    };
    add("first", "b", 4, b"B");
    add("other", "x", 1, b"X");
    add("first", "a", 4, b"A");
    add("first", "old", 2, b"obsolete");
    let tied = snapshot(&node).unwrap();
    add("first", "new", 5, b"new");
    let project = |path: &str, bytes: &[u8]| (path.to_owned(), bytes.to_owned());
    let before = catalog_view(&node, Some(&SnapshotPin::parse(&tied).unwrap()), project).unwrap();
    assert_eq!(before.snapshot, tied);
    let rows = &before.streams["p/s/first"];
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, project("a", b"A"));
    assert_eq!(rows[1].1, project("b", b"B"));
    let after = catalog_view(&node, None, project).unwrap();
    assert_eq!(after.snapshot, snapshot(&node).unwrap());
    assert_eq!(after.streams["p/s/first"].len(), 1);
    assert_eq!(after.streams["p/s/first"][0].1, project("new", b"new"));
    assert_eq!(after.streams["p/s/other"][0].1, project("x", b"X"));
    let wrong = format!("4:{}", "0".repeat(64));
    assert!(catalog_view(&node, Some(&SnapshotPin::parse(&wrong).unwrap()), project)
        .unwrap_err()
        .is(Kind::Invalid));
    node.close().unwrap();
}
