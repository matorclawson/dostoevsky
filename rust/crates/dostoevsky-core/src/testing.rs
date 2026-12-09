//! A limit of time for a test that can wait: for a connection, a thread, a process or a condition. The test
//! harness has none, so a test that waits for what never comes holds its run, and whatever waits for that run,
//! until somebody ends it by hand. No Go file is mirrored: `go test` has its own limit of ten minutes.
//!
//! The server and command crates compile this file into their own tests by its path.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Child, ChildStderr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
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

/// The processes the tests have started and nobody has waited for yet. Each is here as the `Child` itself, so
/// nothing outside this file can wait for it; and every wait for one that has ended takes it out of the list
/// before the lock is given up. A process's number is its own until it is waited for, so a number in this
/// list, read under the lock, is that child's and nobody else's.
static CHILDREN: Mutex<Vec<(u64, Child)>> = Mutex::new(Vec::new());

/// The next registration. A child is found in the list by its registration, which no other child ever has,
/// and not by its number, which the system gives to another process once the child has been waited for.
static REGISTERED: AtomicU64 = AtomicU64::new(0);

fn children() -> MutexGuard<'static, Vec<(u64, Child)>> {
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

/// A child a test has given up to be supervised: what the test may still do with it. It finds the child in the
/// list by the registration it was given there, and does nothing once the child is no longer there: a later
/// child that has the same number from the system has another registration, and this handle does not find it.
/// When it is dropped the child is killed, if it has not ended, and waited for.
#[allow(dead_code)]
pub(crate) struct Supervised {
    registration: u64,
    number: u32,
}

/// What the system says of a supervised child when asked without waiting.
#[allow(dead_code)]
pub(crate) enum Seen {
    /// It runs, or it is stopped and that was already seen.
    Nothing,
    /// It has stopped since it was last asked.
    Stopped,
    /// It has ended and has been waited for: the status as `waitpid` gives it, and the pipe of its standard
    /// error if it had one. The `Child` is not given back: it does not know that it has been waited for, and
    /// would send a signal to its old number if it were asked to kill.
    Ended(i32, Option<ChildStderr>),
    /// It was ended before, by a test or because a test ran out of its time.
    Gone,
}

/// Takes `child`, which nobody has waited for, to be killed and waited for if a test runs out of its time. The
/// run ends there without a destructor, so a guard that kills its child when it is dropped would not act.
#[allow(dead_code)]
pub(crate) fn supervise(child: Child) -> Supervised {
    let number = child.id();
    let registration = REGISTERED.fetch_add(1, Ordering::SeqCst);
    children().push((registration, child));
    Supervised { registration, number }
}

#[allow(dead_code)]
impl Supervised {
    /// The child's number, for words only: to write it down or to print it. Never a thing to send a signal to.
    pub(crate) fn id(&self) -> u32 {
        self.number
    }

    /// For the test of a handle kept after its child was waited for: a handle with this one's registration and
    /// `other`'s number, as this one would be if the system had given its child's number to `other`'s child,
    /// which the system cannot be made to do.
    pub(crate) fn with_the_number_of(&self, other: &Supervised) -> Supervised {
        Supervised {
            registration: self.registration,
            number: other.number,
        }
    }

    /// Where the child is in the list, if nobody has waited for it: found by its registration.
    fn place(&self, children: &[(u64, Child)]) -> Option<usize> {
        children
            .iter()
            .position(|(registration, _)| *registration == self.registration)
    }

    /// Sends the child a signal, if it has not been waited for, and says whether it was sent.
    #[cfg(unix)]
    pub(crate) fn signal(&self, signal: i32) -> bool {
        let children = children();
        // SAFETY: the child is in the list and the lock is held, so nobody has waited for it and nobody can
        // until the call has returned: the number is this child's.
        self.place(&children).is_some() && unsafe { kill(self.number as i32, signal) } == 0
    }

    /// Asks the system about the child, without waiting, as `Child` cannot be asked: whether it has stopped.
    /// One that has ended is waited for by this call and leaves the list in the same hold of the lock.
    #[cfg(unix)]
    pub(crate) fn seen(&self) -> Seen {
        const WNOHANG: i32 = 1;
        const WUNTRACED: i32 = 2;
        let mut children = children();
        let Some(at) = self.place(&children) else {
            return Seen::Gone;
        };
        let mut status = 0;
        // SAFETY: as in `signal`: the child has not been waited for, and the lock is held.
        let pid = unsafe { waitpid(self.number as i32, &mut status, WNOHANG | WUNTRACED) };
        assert!(pid >= 0, "waitpid: {}", std::io::Error::last_os_error());
        if pid == 0 {
            return Seen::Nothing;
        }
        if status & 0xff == 0x7f {
            return Seen::Stopped;
        }
        // The child has been waited for just above, by its number, and is dropped here without a second wait.
        #[allow(clippy::zombie_processes)]
        let (_, mut child) = children.swap_remove(at);
        Seen::Ended(status, child.stderr.take())
    }

    /// Kills the child, a stopped one like a running one, and waits for it, if nobody has yet.
    pub(crate) fn end(&self) {
        let mut children = children();
        if let Some(at) = self.place(&children) {
            end_one(children.swap_remove(at).1);
        }
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.end();
    }
}

/// Kills and waits for a child taken from the list while the list's lock is held. `Child` knows that it has
/// not been waited for, since only this file could have, and this file takes a child out when it does.
fn end_one(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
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
            // No destructor runs after this, so the children are ended here. The lock is kept to the end of the
            // process: a test that still runs can neither wait for a child nor send one a signal meanwhile.
            let mut children = children();
            for (_, child) in children.drain(..) {
                end_one(child);
            }
            std::process::exit(124);
        }
    }
}
