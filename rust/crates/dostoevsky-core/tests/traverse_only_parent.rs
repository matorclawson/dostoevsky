//! A store below a directory that this user may pass through but not list or write, as a host that keeps each
//! tenant's directory under a `0711` parent sets it up.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;

use dostoevsky_core::journal::mkdir_durable;
use dostoevsky_core::node::{Config, Node};
use dostoevsky_core::workflow_log::WorkflowLog;
use dostoevsky_format::gobind::Slice;

#[test]
fn a_parent_that_can_only_be_passed_through_does_not_stop_a_store_opening() {
    let top = std::env::temp_dir().join(format!("dost-traverse-{}", std::process::id()));
    let parent = top.join("parent");
    let store = parent.join("mine").join("store");
    fs::create_dir_all(&store).unwrap();
    let mode = |m| fs::set_permissions(&parent, fs::Permissions::from_mode(m)).unwrap();
    mode(0o111);
    let made = mkdir_durable(&store);
    mode(0o700);
    fs::remove_dir_all(&top).unwrap();
    // The superuser is not refused and passes either way.
    made.unwrap();
}

#[test]
fn a_workflow_log_opens_below_a_traverse_only_parent() {
    let top = std::env::temp_dir().join(format!("dost-traverse-log-{}", std::process::id()));
    let parent = top.join("parent");
    let store = parent.join("mine").join("store");
    fs::create_dir_all(parent.join("mine")).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
    let opened = WorkflowLog::open(&store).and_then(|log| log.close());
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let created = store.join("WORKFLOW-ID").exists();
    fs::remove_dir_all(&top).unwrap();
    opened.unwrap();
    assert!(created);
}

#[test]
fn legacy_node_opens_below_a_traverse_only_parent() {
    check_node(false);
}

#[test]
fn segmented_node_opens_below_a_traverse_only_parent() {
    check_node(true);
}

fn check_node(segmented: bool) {
    let top = std::env::temp_dir().join(format!("dost-traverse-node-{}-{segmented}", std::process::id()));
    let parent = top.join("parent");
    let store = parent.join("mine").join("store");
    fs::create_dir_all(parent.join("mine")).unwrap();
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
    let opened = if segmented {
        Node::open_segmented(&store, &config)
    } else {
        Node::open(&store, &config)
    }
    .and_then(|node| node.close());
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let created = store.join("journal.v1").exists();
    fs::remove_dir_all(&top).unwrap();
    opened.unwrap();
    assert!(created, "segmented {segmented}");
}
