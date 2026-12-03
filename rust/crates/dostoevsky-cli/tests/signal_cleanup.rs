//! `dost-storage` stopped by a signal in the middle of a migration and of a backup: the work ends where it looks at
//! its context, the tool ends with 1 and says the context was cancelled, and nothing of the destination is left,
//! neither the directory nor the hidden one it is staged in. The tool is the built binary, in a process of its own.

use dostoevsky_core::node::{Config, Context, Message, Node};
use dostoevsky_format::gobind::Slice;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch() -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-cancel-{}-{number}", std::process::id()));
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

/// Starts the tool, waits until the hidden staging directory of `dest` is there, sends the signal, and gives the
/// exit status and what was written to standard error.
fn stopped(top: &Path, mode: &str, dest: &str, signal: i32) -> (Option<i32>, String) {
    let child = Command::new(env!("CARGO_BIN_EXE_dost-storage"))
        .current_dir(top)
        .args(["-mode", mode, "-data", "store", "-config", "config.json", "-dest", dest])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let staged = format!(".{dest}.backup-");
    let until = Instant::now() + Duration::from_secs(60);
    while !names(top).iter().any(|name| name.starts_with(&staged)) {
        assert!(Instant::now() < until, "{mode}: nothing was staged");
        std::thread::yield_now();
    }
    // SAFETY: sends a signal to the child this test started and still holds.
    assert_eq!(unsafe { kill(child.id() as i32, signal) }, 0);
    let done = child.wait_with_output().unwrap();
    (done.status.code(), String::from_utf8(done.stderr).unwrap())
}

#[test]
fn a_signal_ends_the_work_and_nothing_of_the_destination_is_left() {
    let top = own_scratch();
    // A legacy store large enough that the work is still under way when the signal arrives: 32 records of a
    // megabyte each. A migration looks at its context before each record, a backup before each 128 KiB.
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    std::fs::write(
        top.join("config.json"),
        br#"{"Node":"a","Nodes":["a"],"Topics":{"events":1}}"#,
    )
    .unwrap();
    let n = Node::open(&top.join("store"), &config).unwrap();
    for _ in 0..32 {
        let message = Message {
            key: String::new(),
            value: Some(vec![b'v'; 1 << 20]),
            id: String::new(),
        };
        n.publish(&Context::background(), "events", message).unwrap();
    }
    n.close().unwrap();
    let journal = std::fs::read(top.join("store/journal.v1")).unwrap();
    let before = names(&top);
    assert_eq!(before, ["config.json", "store"]);

    for (mode, signal) in [
        ("migrate", SIGTERM),
        ("backup", SIGTERM),
        ("migrate", SIGINT),
        ("backup", SIGINT),
    ] {
        let (status, said) = stopped(&top, mode, "out", signal);
        assert_eq!(
            (status, said.as_str()),
            (Some(1), "context canceled\n"),
            "{mode}, signal {signal}"
        );
        assert_eq!(
            names(&top),
            before,
            "{mode}, signal {signal}: something of the destination is left"
        );
        assert_eq!(names(&top.join("store")), ["journal.lock", "journal.v1"]);
    }
    assert!(
        std::fs::read(top.join("store/journal.v1")).unwrap() == journal,
        "the source changed"
    );

    // Left alone, the same commands finish, so the store and the arguments were sound.
    for mode in ["migrate", "backup"] {
        let done = Command::new(env!("CARGO_BIN_EXE_dost-storage"))
            .current_dir(&top)
            .args(["-mode", mode, "-data", "store", "-config", "config.json", "-dest", mode])
            .output()
            .unwrap();
        assert_eq!(
            (done.status.code(), done.stderr.as_slice()),
            (Some(0), &b""[..]),
            "{mode}"
        );
    }
    assert_eq!(names(&top), ["backup", "config.json", "migrate", "store"]);
    std::fs::remove_dir_all(&top).unwrap();
}
