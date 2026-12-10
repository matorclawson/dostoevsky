//! The workflow log through what it offers other crates. `src/workflow_log_tests.rs` replays Go's vectors.

use dostoevsky_core::batch::Limits;
use dostoevsky_core::node::{Config, Context, Message, Node, Partition};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_core::workflow_log::WorkflowLog;
use dostoevsky_format::gobind::Slice;
use std::path::PathBuf;

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch() -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-workflow-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

fn item(value: &str) -> Publication {
    Publication {
        topic: "transitions".into(),
        message: Message {
            key: String::new(),
            value: Some(value.as_bytes().to_vec()),
            id: String::new(),
        },
    }
}

fn values(l: &WorkflowLog) -> Vec<String> {
    let limits = Limits {
        records: 10,
        bytes: 1000,
    };
    let page = l
        .read_batch(
            &Context::background(),
            &Partition::new("transitions", 0),
            0,
            limits,
            false,
        )
        .unwrap();
    page.records
        .iter()
        .map(|r| String::from_utf8(r.value.get().unwrap_or_default().to_vec()).unwrap())
        .collect()
}

#[test]
fn a_store_from_before_the_witness_is_adopted_and_then_only_the_workflow_log_opens_it() {
    let dir = own_scratch();
    let ctx = Context::background();
    let mut nodes = Slice::default();
    nodes.set(vec!["workflow".to_string()]);
    let cfg = Config {
        node: "workflow".into(),
        nodes,
        topics: Some(vec![("transitions".to_string(), 1)]),
    };
    let n = Node::open_segmented(&dir, &cfg).unwrap();
    n.publish(&ctx, "transitions", item("old").message).unwrap();
    n.close().unwrap();

    if std::env::var_os("DOSTOEVSKY_SEGMENT_FORMAT").is_some_and(|v| v == "4") {
        // The environment made that store with full-length segments. The workflow log reads a segment by its
        // size, so it refuses the store and leaves every file of it as it was.
        let files = || {
            let segment = dir.join("segments").join("seg-0000000000000001.log");
            (
                std::fs::read(segment).unwrap(),
                std::fs::read(dir.join("journal.v1")).unwrap(),
            )
        };
        let before = files();
        let refused = WorkflowLog::open(&dir).unwrap_err().to_string();
        assert!(refused.contains("version 4"), "{refused}");
        assert!(files() == before && !dir.join("WORKFLOW-ID").exists());
        Node::open_segmented(&dir, &cfg).unwrap().close().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }

    // A replay that refuses leaves the older format as it was.
    let marker = std::fs::read(dir.join("journal.v1")).unwrap();
    let refused = WorkflowLog::open_replaying(
        &dir,
        Some(&mut |l: &WorkflowLog| {
            assert_eq!(values(l), ["old"]);
            Err(dostoevsky_core::errors::Error::other("not this time"))
        }),
    );
    assert_eq!(refused.unwrap_err().to_string(), "not this time");
    assert_eq!(std::fs::read(dir.join("journal.v1")).unwrap(), marker);
    assert!(!dir.join("WORKFLOW-ID").exists());

    let l = WorkflowLog::open(&dir).unwrap();
    l.publish_batch(&ctx, &[item("new"), item("newer")]).unwrap();
    l.close().unwrap();
    assert_eq!(std::fs::read(dir.join("WORKFLOW-ID")).unwrap().len(), 16);
    assert_eq!(std::fs::read(dir.join("journal.v1")).unwrap().len(), 113);

    // The ordinary writer cannot go round the witness.
    assert!(Node::open_segmented(&dir, &cfg).is_err());
    assert!(Node::open(&dir, &cfg).is_err());

    let l = WorkflowLog::open(&dir).unwrap();
    assert_eq!(values(&l), ["old", "new", "newer"]);
    l.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
