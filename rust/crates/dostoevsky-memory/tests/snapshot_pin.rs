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
