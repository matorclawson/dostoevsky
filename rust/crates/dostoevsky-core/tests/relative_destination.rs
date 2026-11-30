//! A destination named relative to the working directory, with `..` in it, is where Go would put it. The working
//! directory belongs to the process, so this file holds one test.

use dostoevsky_core::node::{Config, Context, Message, Node};
use dostoevsky_format::gobind::Slice;
use std::path::{Path, PathBuf};

fn config() -> Config {
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    Config {
        node: "a".into(),
        nodes,
        topics: Some([("events".to_string(), 1)].into_iter().collect()),
    }
}

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch() -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-relative-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_backup_and_a_migration_to_a_parent_relative_destination_go_there() {
    let top = own_scratch();
    let work = top.join("work");
    std::fs::create_dir(&work).unwrap();
    std::env::set_current_dir(&work).unwrap();
    let ctx = Context::background();
    let n = Node::open(Path::new("store"), &config()).unwrap();
    let message = Message {
        key: String::new(),
        value: Some(b"v".to_vec()),
        id: "id".to_string(),
    };
    n.publish(&ctx, "events", message).unwrap();
    n.backup(&ctx, Path::new("../copy")).unwrap();
    n.migrate_segmented(&ctx, Path::new("inside/../../moved")).unwrap();
    n.close().unwrap();
    assert_eq!(names(&work), ["store"]);
    assert_eq!(names(&top), ["copy", "moved", "work"]);
    assert_eq!(names(&top.join("copy")), ["journal.v1"]);
    assert!(top.join("moved").join("segments").is_dir());
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    std::fs::remove_dir_all(&top).unwrap();
}
