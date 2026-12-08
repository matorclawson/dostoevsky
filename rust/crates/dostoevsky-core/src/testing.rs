//! A limit of time for a test that can wait: for a connection, a thread, a process or a condition. The test
//! harness has none, so a test that waits for what never comes holds its run, and whatever waits for that run,
//! until somebody ends it by hand. No Go file is mirrored: `go test` has its own limit of ten minutes.
//!
//! The server and command crates compile this file into their own tests by its path.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The time a test may take. The longest wait a test makes on purpose is 20 s.
const LIMIT: Duration = Duration::from_secs(300);

/// For the test of this file: another limit, in milliseconds, for a process started with it.
const LIMIT_VARIABLE: &str = "DOSTOEVSKY_TEST_LIMIT_MS";

fn allowed() -> Duration {
    static ALLOWED: OnceLock<Duration> = OnceLock::new();
    *ALLOWED.get_or_init(|| {
        std::env::var(LIMIT_VARIABLE)
            .ok()
            .and_then(|ms| ms.parse().ok())
            .map_or(LIMIT, Duration::from_millis)
    })
}

/// The processes the tests have started and not yet waited for, by number.
static CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

/// Has `pid`, a child of this process that has not been waited for, killed and waited for if a test runs out of
/// its time. The run ends there without a destructor, so a guard that kills its child when it is dropped
/// would not act.
#[allow(dead_code)]
pub(crate) fn supervise(pid: u32) {
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner).push(pid);
}

/// The child has been waited for by its test, and its number is no longer its own.
#[allow(dead_code)]
pub(crate) fn release(pid: u32) {
    CHILDREN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|other| *other != pid);
}

/// Kills a supervised child and waits for it, for a guard that is dropped.
#[allow(dead_code)]
pub(crate) fn end(pid: u32) {
    let mut children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
    if children.contains(&pid) {
        end_one(pid);
        children.retain(|other| *other != pid);
    }
}

fn end_one(pid: u32) {
    #[cfg(unix)]
    // SAFETY: the number is a child's that this process started and has not waited for, so it is still that
    // child's own. A stopped process is killed like a running one.
    unsafe {
        kill(pid as i32, 9);
        waitpid(pid as i32, &mut 0, 0);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The tests that run now, each with its name and when it began.
static RUNNING: OnceLock<Mutex<BTreeMap<u64, (String, Instant)>>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A test's entry among those that run; it is taken out when the test's thread ends, however it ends.
struct Entry(u64);

impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(running) = RUNNING.get() {
            running.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.0);
        }
    }
}

thread_local! {
    static OWN: RefCell<Option<Entry>> = const { RefCell::new(None) };
}

/// Called first in a test, or right after the test has taken a turn it shares with others, so that its wait for
/// the turn is not counted: from here the test has [`LIMIT`] to end in. One that has not is named on standard
/// error, the children the tests supervise are killed and waited for, and the whole run of tests ends there
/// with status 124, since a thread that waits cannot be ended alone.
pub(crate) fn limit() {
    let running = RUNNING.get_or_init(|| {
        std::thread::spawn(watch);
        Mutex::new(BTreeMap::new())
    });
    let name = std::thread::current().name().unwrap_or("a test").to_string();
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, (name, Instant::now()));
    OWN.with(|own| *own.borrow_mut() = Some(Entry(id)));
}

fn watch() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Some(running) = RUNNING.get() else {
            continue;
        };
        let late: Vec<String> = running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|(_, began)| began.elapsed() > allowed())
            .map(|(name, _)| name.clone())
            .collect();
        if !late.is_empty() {
            // Written to the descriptor itself. What a test prints, and a thread that a test started, is kept by
            // the harness until the test ends, and is lost when the process exits.
            let mut out = std::io::stderr().lock();
            for name in late {
                let _ = writeln!(out, "NOT ENDED within {} s: {name}", allowed().as_secs());
            }
            let _ = out.flush();
            drop(out);
            // No destructor runs after this, so the children are ended here.
            let children = std::mem::take(&mut *CHILDREN.lock().unwrap_or_else(PoisonError::into_inner));
            for pid in children {
                end_one(pid);
            }
            std::process::exit(124);
        }
    }
}
