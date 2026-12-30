//! `dostoevsky storage` stopped by a signal in the middle of a migration and of a backup: the work ends where it looks at
//! its context, the tool ends with 1 and says the context was cancelled, and nothing of the destination is left,
//! neither the directory nor the hidden one it is staged in. The tool is the built binary, in a process of its own,
//! which the test stops and continues so that the signal reaches it while it is held in the middle of the work.

#[path = "../test-support/core_testing.rs"]
mod testing;

use dostoevsky_core::node::{Config, Context, Message, Node};
use dostoevsky_format::gobind::Slice;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
/// The longest any one wait for the tool lasts.
const LIMIT: Duration = Duration::from_secs(60);

#[cfg(any(target_os = "linux", target_os = "android"))]
const SIGSTOP: i32 = 19;
#[cfg(any(target_os = "linux", target_os = "android"))]
const SIGCONT: i32 = 18;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const SIGSTOP: i32 = 17;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const SIGCONT: i32 = 19;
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

/// What the system says of the tool when asked.
enum Seen {
    /// It runs, or it is stopped and that was already seen.
    Nothing,
    /// It has stopped since it was last asked.
    Stopped,
    /// It has ended, with this status and these words on standard error.
    Ended(Option<i32>, String),
}

/// The tool in a process of its own. However the test leaves, by a return or by a failed assertion, the process
/// is killed if it has not ended and is waited for, so none outlives the test and none is left unreaped: the
/// supervisor does it when `child` is dropped. Every signal and every wait goes through the supervisor too,
/// which alone holds the process, so that neither can reach a process that has been waited for.
struct Tool {
    child: testing::Supervised,
    ended: bool,
}

impl Tool {
    fn start(top: &Path, mode: &str, dest: &str) -> Tool {
        let child = Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
            .arg("storage")
            .current_dir(top)
            .args(["-mode", mode, "-data", "store", "-config", "config.json", "-dest", dest])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A test that runs out of its time ends the run without any guard's drop: the supervisor ends the tool.
        Tool {
            child: testing::supervise(child),
            ended: false,
        }
    }

    fn send(&self, signal: i32) {
        assert!(!self.ended);
        assert!(self.child.signal(signal), "signal {signal} was not sent");
    }

    /// Asks the system, without waiting.
    fn seen(&mut self) -> Seen {
        assert!(!self.ended);
        let (status, stderr) = match self.child.seen() {
            testing::Seen::Nothing => return Seen::Nothing,
            testing::Seen::Stopped => return Seen::Stopped,
            testing::Seen::Ended(status, stderr) => (status, stderr),
            testing::Seen::Gone => panic!("the tool was ended by another"),
        };
        self.ended = true;
        // The process is gone, so its end of the pipe is closed and the read ends.
        let mut said = String::new();
        stderr.unwrap().read_to_string(&mut said).unwrap();
        // An exit has a status; an end by a signal has none.
        Seen::Ended((status & 0x7f == 0).then_some((status >> 8) & 0xff), said)
    }

    /// Stops the running tool and waits, no longer than `LIMIT`, until the system says it has stopped or ended.
    /// A stopped process does nothing until it is continued: this is what holds the tool where it is.
    fn hold(&mut self, what: &str) -> Seen {
        self.send(SIGSTOP);
        let until = Instant::now() + LIMIT;
        loop {
            match self.seen() {
                Seen::Nothing => assert!(Instant::now() < until, "{what}: the tool did not stop"),
                seen => return seen,
            }
            std::hint::spin_loop();
        }
    }

    /// Waits for the process to end, no longer than `LIMIT`.
    fn finish(mut self, what: &str) -> (Option<i32>, String) {
        let until = Instant::now() + LIMIT;
        loop {
            if let Seen::Ended(status, said) = self.seen() {
                return (status, said);
            }
            assert!(Instant::now() < until, "{what}: the tool did not end");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The bytes of every file under `dir`.
fn bytes_under(dir: &Path) -> u64 {
    let mut total = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let about = entry.metadata().unwrap();
        total += if about.is_dir() {
            bytes_under(&entry.path())
        } else {
            about.len()
        };
    }
    total
}

/// Removes whatever a tool that was not let finish, or that finished, left beside the store.
fn clear(top: &Path, before: &[String]) {
    for name in names(top) {
        if !before.contains(&name) {
            std::fs::remove_dir_all(top.join(name)).unwrap();
        }
    }
}

/// Runs the tool to the middle of its work, holds it there, sends the signal while it is held, lets it go, and
/// gives the exit status and what was written to standard error.
///
/// The tool is stopped as soon as it has started, and is then let run a short while at a time. Each time it is
/// stopped again the directory is looked at, and a stopped tool changes nothing while that is done. Once the
/// hidden staging directory of `dest` is there and holds less than half of the `source` bytes, the tool is
/// inside the copy with more than half of it to do, a copy that looks at its context before every record or
/// every 128 KiB. The signal is sent to the stopped tool, which takes it when it is continued and before it
/// does anything else. So the tool cannot have finished before the signal: it is held, not watched for.
///
/// A while that was long enough for the tool to go from nothing staged past half of the copy is seen as such,
/// and the work is begun again from nothing with a while a quarter as long, down to no while at all between
/// continuing and stopping. A tool that ends on its own with anything but a finished destination, that does
/// not stop, or that does not end after the signal fails the test, as does one never caught inside the copy.
fn stopped(top: &Path, mode: &str, dest: &str, signal: i32, source: u64) -> (Option<i32>, String) {
    let before = names(top);
    let staged = format!(".{dest}.backup-");
    let mut run = Duration::from_micros(256);
    for _ in 0..12 {
        let mut tool = Tool::start(top, mode, dest);
        let until = Instant::now() + LIMIT;
        let mut seen = tool.hold(mode);
        loop {
            if let Seen::Ended(status, said) = seen {
                assert!(
                    status == Some(0) && names(top).iter().any(|name| name == dest),
                    "{mode}: the tool ended with {status:?} before the signal, saying {said:?}"
                );
                break; // it finished within one while
            }
            let now = names(top);
            if let Some(stage) = now.iter().find(|name| name.starts_with(&staged)) {
                if bytes_under(&top.join(stage)) * 2 < source {
                    tool.send(signal);
                    tool.send(SIGCONT);
                    return tool.finish(mode);
                }
                break; // past the half
            }
            if now.iter().any(|name| name == dest) {
                break; // published, and about to end
            }
            assert!(Instant::now() < until, "{mode}: nothing was staged");
            tool.send(SIGCONT);
            if !run.is_zero() {
                std::thread::sleep(run);
            }
            seen = tool.hold(mode);
        }
        drop(tool);
        clear(top, &before);
        run /= 4;
    }
    panic!("{mode}: the tool was never held inside its work");
}

#[test]
fn a_signal_ends_the_work_and_nothing_of_the_destination_is_left() {
    testing::limit();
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
        let (status, said) = stopped(&top, mode, "out", signal, journal.len() as u64);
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
        let (status, said) = Tool::start(&top, mode, mode).finish(mode);
        assert_eq!((status, said.as_str()), (Some(0), ""), "{mode}");
    }
    assert_eq!(names(&top), ["backup", "config.json", "migrate", "store"]);
    std::fs::remove_dir_all(&top).unwrap();
}
