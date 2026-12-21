#[path = "../../../tests/support/temp_dir.rs"]
mod temp_dir;
use dostoevsky_core::errors::Kind;
use dostoevsky_core::node::{Context, Message};
use dostoevsky_format::sha256;
use dostoevsky_memory::{get, open, put};
use temp_dir::TempDir;

#[test]
fn get_reads_one_revision_by_its_producer_id() {
    let dir = TempDir::new("get-by-id");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    std::fs::write(&file, b"record").unwrap();
    let hash = sha256::hex(&sha256::digest(b"record"));
    let id = format!("project/stream/item/rev/{hash}");
    put(&node, &id, &hash, &file, 1, "doc.md").unwrap();
    let (path, bytes) = get(&node, &format!("{id}/1")).unwrap().unwrap();
    assert_eq!((path.as_str(), bytes.as_slice()), ("doc.md", &b"record"[..]));
    assert!(get(&node, &format!("{id}/2")).unwrap().is_none());
}

#[test]
fn get_refuses_a_record_stored_under_another_key() {
    let dir = TempDir::new("get-key");
    let node = open(&dir.0.join("store")).unwrap();
    let hash = sha256::hex(&sha256::digest(b"record"));
    let producer = format!("project/stream/item/rev/{hash}/1");
    node.publish(
        &Context::background(),
        "memory",
        Message {
            key: "other/stream/item".into(),
            id: producer.clone(),
            value: Some(b"doc.md\0record".to_vec()),
        },
    )
    .unwrap();
    // A scan refuses such a record, so the indexed lookup must too.
    let error = get(&node, &producer).unwrap_err();
    assert!(error.is(Kind::CorruptLog), "{error}");
}

#[test]
fn get_refuses_content_that_does_not_match_its_digest() {
    let dir = TempDir::new("get-digest");
    let node = open(&dir.0.join("store")).unwrap();
    let hash = sha256::hex(&sha256::digest(b"record"));
    let producer = format!("project/stream/item/rev/{hash}/1");
    node.publish(
        &Context::background(),
        "memory",
        Message {
            key: "project/stream/item".into(),
            id: producer.clone(),
            value: Some(b"doc.md\0other".to_vec()),
        },
    )
    .unwrap();
    let error = get(&node, &producer).unwrap_err();
    assert!(error.is(Kind::CorruptLog), "{error}");
}
