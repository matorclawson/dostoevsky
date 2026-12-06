//! The memory writer must propagate a failed segment sync to its caller.
use dostoevsky_core::seam;
use dostoevsky_format::sha256;
use dostoevsky_memory::{ids, open, put};
use std::fs;

#[test]
fn failed_sync_is_not_acknowledged_and_the_same_input_can_be_retried() {
    let root = std::env::temp_dir().join(format!("memory-sync-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let file = root.join("record");
    fs::write(&file, b"revision").unwrap();
    let hash = sha256::hex(&sha256::digest(b"revision"));
    let id = format!("atlas/press/SOW-1/revision/{hash}");
    let store = root.join("store");
    {
        let node = open(&store).unwrap();
        seam::arm("segment.sync", false, 0).unwrap();
        let result = put(&node, &id, &hash, &file, 7, "docs/revision.md");
        assert!(seam::disarm());
        assert!(result.is_err());
        node.close().unwrap();
    }
    let node = open(&store).unwrap();
    put(&node, &id, &hash, &file, 7, "docs/revision.md").unwrap();
    let rows = ids(&node, "").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((&rows[0].id, rows[0].order), (&id, 7));
    node.close().unwrap();
    fs::remove_dir_all(root).unwrap();
}
