//! A single embedded workflow in a new directory supplied by the caller.
use dostoevsky_workflow::store::{Step, Store};
use std::path::Path;

fn main() {
    let path = std::env::args().nth(1).expect("supply a new workflow directory");
    assert!(!Path::new(&path).exists(), "workflow directory already exists");
    let store = Store::open(Path::new(&path)).expect("open store");
    store
        .register(
            "work",
            1,
            &[Step {
                kind: "activity".into(),
                name: "send".into(),
                attempts: 1,
                backoff_millis: 0,
            }],
        )
        .expect("register workflow");
    assert!(store
        .start_once("run-1", "work", 1, "jobs", b"0", &[])
        .expect("start workflow"));
    let task = store.poll("jobs", 60_000).expect("poll").expect("task");
    store.finish(&task.run, &task.token, Some(b"1"), b"").expect("finish");
    store.close().expect("close store");
    let reopened = Store::open(Path::new(&path)).expect("reopen store");
    let history = reopened.history("run-1", 0, 100).expect("history");
    assert!(!history.is_empty());
    println!("Completed {} and reopened {} history events", task.run, history.len());
    reopened.close().expect("close store");
}
