//! The limit of time of a test, tried on this file's own tests in a process of their own: a test that does not
//! end is named although the harness keeps what tests print, the run ends with 124, and a child the test
//! supervises does not outlive it. And a handle whose child was waited for does nothing to a later child.

mod testing {
    include!("../src/testing.rs");

    impl Supervised {
        /// For the test of a handle kept after its child was waited for: a handle with this one's registration
        /// and `other`'s number, as this one would be if the system had given its child's number to `other`'s
        /// child, which the system cannot be made to do. It is here and not in the file every crate's tests
        /// compile: no other test may make a handle.
        pub(crate) fn with_the_number_of(&self, other: &Supervised) -> Supervised {
            Supervised {
                registration: self.registration,
                number: other.number,
            }
        }
    }
}

use std::process::{Command, Stdio};
use std::time::Duration;

/// Set for the process whose test is to run out of its time: the file its child's number is written to.
const LATE: &str = "DOSTOEVSKY_TEST_LATE";

extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Set for the child of that process, which only lasts.
const LASTS: &str = "DOSTOEVSKY_TEST_LASTS";

/// Does nothing in an ordinary run. As the child of the test below it lasts a minute.
#[test]
fn a_child_that_lasts() {
    if std::env::var_os(LASTS).is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// Does nothing in an ordinary run. In the process started below it starts a child that would last a minute,
/// has it supervised, and waits longer than the limit that process was given.
#[test]
fn a_test_that_does_not_end() {
    let Some(file) = std::env::var_os(LATE) else {
        return;
    };
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_child_that_lasts"])
        .env(LASTS, "1")
        .env_remove(LATE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let child = testing::supervise(child);
    std::fs::write(file, child.id().to_string()).unwrap();
    // The limit is counted from here and not from the test's first line, as it is elsewhere: this limit is a
    // third of a second, and a process that is slow to start must not take it before the child is supervised
    // and its number written, which the test below reads.
    testing::limit();
    std::thread::sleep(Duration::from_secs(60));
    // Not come to when the limit works: the process has ended by then, and the supervisor has waited for the
    // child. If it is come to, the child is ended as this is dropped.
    drop(child);
}

#[test]
fn a_test_past_its_limit_is_named_its_child_is_ended_and_the_run_ends_with_124() {
    testing::limit();
    let file = std::env::temp_dir().join(format!("dostoevsky-limit-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    // Without `--nocapture`: the harness keeps what the test prints, as in an ordinary run.
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_test_that_does_not_end"])
        .env(LATE, &file)
        .env("DOSTOEVSKY_TEST_LIMIT_MS", "300")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(124), "{said}");
    assert!(said.contains("NOT ENDED within"), "{said}");
    assert!(said.contains("a_test_that_does_not_end"), "{said}");
    let pid: i32 = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    let _ = std::fs::remove_file(&file);
    // The child was killed and waited for before the process ended, so nothing has that number now.
    // SAFETY: signal 0 sends nothing; it asks whether there is such a process.
    assert_eq!(unsafe { kill(pid, 0) }, -1, "process {pid} is still there");
}

/// A child of this test that would last a minute, supervised.
fn lasting() -> testing::Supervised {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_child_that_lasts"])
        .env(LASTS, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    testing::supervise(child)
}

#[test]
fn a_handle_whose_child_was_waited_for_does_nothing_to_a_later_child() {
    testing::limit();
    const KILL: i32 = 9;
    let first = lasting();
    first.end();
    let later = lasting();
    // The first handle as it would be if the system had given its child's number to the later child.
    let stale = first.with_the_number_of(&later);
    assert_eq!(stale.id(), later.id());
    assert!(!stale.signal(KILL));
    assert!(matches!(stale.seen(), testing::Seen::Gone));
    stale.end();
    drop(stale);
    drop(first);
    // The later child was sent nothing and was not waited for: it runs, and its own handle finds it.
    assert!(matches!(later.seen(), testing::Seen::Nothing));
    assert!(later.signal(0));
    later.end();
    assert!(matches!(later.seen(), testing::Seen::Gone));
}
