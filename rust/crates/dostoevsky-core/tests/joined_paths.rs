//! Go reaches every file of a store through `filepath.Join`, which cleans the path it makes: a `..` takes the name
//! before it away in the text. After a symbolic link that is another directory than the one the system would
//! reach. `link/../store` is `store`, and the store beside the link's target is left alone.

use dostoevsky_core::node::{Config, Context, Message, Node};
use dostoevsky_core::workflow_log::WorkflowLog;
use dostoevsky_format::gobind::Slice;
use std::path::{Path, PathBuf};

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch(stem: &str) -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

fn config() -> Config {
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// `top/store` is where the cleaned path leads, `top/other/store` where the path as spelled leads, through
/// `top/link`, which points at `top/other/sub`.
fn layout(stem: &str) -> (PathBuf, PathBuf) {
    let top = own_scratch(stem);
    std::fs::create_dir_all(top.join("store")).unwrap();
    std::fs::create_dir_all(top.join("other/store")).unwrap();
    std::fs::create_dir_all(top.join("other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", top.join("link")).unwrap();
    let spelled = top.join("link/../store");
    (top, spelled)
}

#[test]
fn a_store_is_opened_where_the_cleaned_path_leads() {
    for segmented in [false, true] {
        let (top, spelled) = layout("joined");
        let ctx = Context::background();
        let n = if segmented {
            Node::open_segmented(&spelled, &config()).unwrap()
        } else {
            Node::open(&spelled, &config()).unwrap()
        };
        let message = Message {
            key: String::new(),
            value: Some(b"here".to_vec()),
            id: String::new(),
        };
        n.publish(&ctx, "events", message).unwrap();
        n.close().unwrap();
        assert!(names(&top.join("other/store")).is_empty(), "segmented {segmented}");
        let want: &[&str] = if segmented {
            &["journal.lock", "journal.v1", "segments"]
        } else {
            &["journal.lock", "journal.v1"]
        };
        assert_eq!(names(&top.join("store")), want);
        std::fs::remove_dir_all(&top).unwrap();
    }
}

#[test]
fn a_workflow_log_is_opened_where_the_cleaned_path_leads() {
    let (top, spelled) = layout("joined-workflow");
    let l = WorkflowLog::open(&spelled).unwrap();
    l.close().unwrap();
    assert!(names(&top.join("other/store")).is_empty());
    assert_eq!(
        names(&top.join("store")),
        ["WORKFLOW-ID", "journal.lock", "journal.v1", "segments"]
    );
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn a_repair_changes_the_journal_the_cleaned_path_leads_to() {
    let (top, spelled) = layout("joined-repair");
    // A journal damaged from its first byte in each directory.
    let damaged = vec![b'x'; 64];
    std::fs::write(top.join("store/journal.v1"), &damaged).unwrap();
    std::fs::write(top.join("other/store/journal.v1"), &damaged).unwrap();
    let options = dostoevsky_core::repair::RepairOptions::default();
    let (_, done) = dostoevsky_core::repair::repair_journal(&spelled, options);
    done.unwrap();
    assert_eq!(names(&top.join("other/store")), ["journal.v1"]);
    assert_eq!(std::fs::read(top.join("other/store/journal.v1")).unwrap(), damaged);
    assert_eq!(std::fs::read(top.join("store/journal.v1")).unwrap(), b"");
    assert_eq!(
        names(&top.join("store")).len(),
        3,
        "the journal, its lock and the damaged copy"
    );
    std::fs::remove_dir_all(&top).unwrap();
}
