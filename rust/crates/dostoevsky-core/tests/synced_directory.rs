//! The directory that is synced is the one the files were made in. `other/store`, which `link/../store` reaches
//! when it is given to the system as spelled, is not there, so a sync of the spelled path fails.

use dostoevsky_core::node::{Config, Node};
use dostoevsky_core::workflow_log::WorkflowLog;
use dostoevsky_format::gobind::Slice;
use std::path::PathBuf;

/// Makes a directory that was not there, so that what is removed at the end is this test's own. In it, `link`
/// points at `other/sub`, and `link/../store` is cleaned to `store`.
fn layout(stem: &str) -> (PathBuf, PathBuf) {
    for number in 0.. {
        let top = std::env::temp_dir().join(format!("dostoevsky-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&top) {
            Ok(()) => {
                std::fs::create_dir_all(top.join("other/sub")).unwrap();
                std::os::unix::fs::symlink("other/sub", top.join("link")).unwrap();
                let spelled = top.join("link/../store");
                return (top, spelled);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", top.display()),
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

#[test]
fn a_node_opens_through_a_path_whose_spelling_leads_nowhere() {
    for segmented in [false, true] {
        let (top, spelled) = layout("synced-node");
        let n = if segmented {
            Node::open_segmented(&spelled, &config()).unwrap()
        } else {
            Node::open(&spelled, &config()).unwrap()
        };
        n.close().unwrap();
        assert!(top.join("store/journal.v1").exists(), "segmented {segmented}");
        assert!(!top.join("other/store").exists(), "segmented {segmented}");
        std::fs::remove_dir_all(&top).unwrap();
    }
}

#[test]
fn a_workflow_log_opens_through_a_path_whose_spelling_leads_nowhere() {
    let (top, spelled) = layout("synced-workflow");
    let l = WorkflowLog::open(&spelled).unwrap();
    l.close().unwrap();
    assert!(top.join("store/WORKFLOW-ID").exists());
    assert!(!top.join("other/store").exists());
    std::fs::remove_dir_all(&top).unwrap();
}
