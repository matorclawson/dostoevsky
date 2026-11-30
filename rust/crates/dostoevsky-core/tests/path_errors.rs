//! An error of the operating system names the operation and the path, as Go's `*fs.PathError` does.

use dostoevsky_core::node::{Config, Context, Node};
use dostoevsky_format::gobind::Slice;
use std::path::PathBuf;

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
        let dir = std::env::temp_dir().join(format!("dostoevsky-paths-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

#[test]
fn errors_of_the_operating_system_name_the_operation_and_the_path() {
    let top = own_scratch();
    let ctx = Context::background();

    // A journal that is a directory cannot be opened.
    let blocked = top.join("blocked");
    std::fs::create_dir_all(blocked.join("journal.v1")).unwrap();
    let said = match Node::open(&blocked, &config()) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("a journal that is a directory was opened"),
    };
    let want = format!("open {}: is a directory", blocked.join("journal.v1").display());
    assert!(said.ends_with(&want), "{said}");

    // A destination whose parent is missing: the error is the one for the parent.
    let n = Node::open(&top.join("store"), &config()).unwrap();
    for copy in [true, false] {
        let dest = top.join("missing").join("inner");
        let got = if copy {
            n.backup(&ctx, &dest)
        } else {
            n.migrate_segmented(&ctx, &dest)
        };
        let said = match got {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a destination with no parent was written"),
        };
        let want = format!("stat {}: no such file or directory", top.join("missing").display());
        assert!(said.ends_with(&want), "{said}");
    }

    // A directory another node holds: the system's reason, in Go's words, with no number after it.
    let said = match Node::open(&top.join("store"), &config()) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("a directory was opened twice"),
    };
    assert_eq!(said, "lock data directory: resource temporarily unavailable");
    n.close().unwrap();
    std::fs::remove_dir_all(&top).unwrap();
}
