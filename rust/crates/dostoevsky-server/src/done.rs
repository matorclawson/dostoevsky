//! What the server uses of Go's `context.Context` and of a channel that is closed to say "stop": something that
//! ends once, when it is told to or when its time has come, and that wakes those who wait on it. No Go file is
//! mirrored; `wireserver` uses `ctx.Done()` and `context.WithDeadline` where this is used.

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Instant;

/// One waiter's wake-up. A poke is kept until the waiter takes it, so one given before the wait is not lost.
#[derive(Debug, Default)]
pub struct Signal {
    poked: Mutex<bool>,
    wake: Condvar,
}

impl Signal {
    pub fn new() -> Arc<Signal> {
        Arc::new(Signal::default())
    }

    pub fn poke(&self) {
        *self.poked.lock().unwrap() = true;
        self.wake.notify_one();
    }

    /// Waits for a poke and takes it, or returns at `until`.
    pub fn wait(&self, until: Option<Instant>) {
        let mut poked = self.poked.lock().unwrap();
        while !*poked {
            match until {
                None => poked = self.wake.wait(poked).unwrap(),
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return;
                    }
                    poked = self.wake.wait_timeout(poked, left).unwrap().0;
                }
            }
        }
        *poked = false;
    }
}

#[derive(Debug, Default)]
struct Ending {
    closed: bool,
    watchers: Vec<Weak<Signal>>,
}

/// Why a [`Done`] has ended. Go's `context.Canceled` and `context.DeadlineExceeded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Canceled,
    DeadlineExceeded,
}

/// Ends when it is closed, or at its deadline if it has one. Clones are the same thing; [`Done::until`] gives
/// the same thing with a deadline of its own, as Go's `context.WithDeadline` does for a child.
#[derive(Debug, Clone, Default)]
pub struct Done {
    ending: Arc<Mutex<Ending>>,
    deadline: Option<Instant>,
}

impl Done {
    pub fn new() -> Done {
        Done::default()
    }

    /// This, ending at `at` as well, or at its own deadline if that is earlier.
    pub fn until(&self, at: Instant) -> Done {
        Done {
            ending: self.ending.clone(),
            deadline: Some(self.deadline.map_or(at, |own| own.min(at))),
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Ends it and wakes everyone who watches. A second close does nothing.
    pub fn close(&self) {
        let watchers = {
            let mut ending = self.ending.lock().unwrap();
            ending.closed = true;
            std::mem::take(&mut ending.watchers)
        };
        for watcher in watchers.iter().filter_map(Weak::upgrade) {
            watcher.poke();
        }
    }

    /// Go's `ctx.Err()`: why it has ended, or `None` while it has not. A close counts before a deadline.
    pub fn ended(&self) -> Option<Ended> {
        if self.ending.lock().unwrap().closed {
            return Some(Ended::Canceled);
        }
        match self.deadline {
            Some(at) if Instant::now() >= at => Some(Ended::DeadlineExceeded),
            _ => None,
        }
    }

    /// Has `signal` poked when this is closed; at once if it is closed already. A deadline pokes nobody: who
    /// waits with one passes it to [`Signal::wait`].
    pub fn watch(&self, signal: &Arc<Signal>) {
        let mut ending = self.ending.lock().unwrap();
        if ending.closed {
            drop(ending);
            signal.poke();
            return;
        }
        // Those who stopped waiting are forgotten here, so the list is no longer than who waits now.
        ending.watchers.retain(|w| w.strong_count() > 0);
        ending.watchers.push(Arc::downgrade(signal));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_poke_before_the_wait_is_kept_and_taken_once() {
        crate::testing::limit();
        let s = Signal::new();
        s.poke();
        s.wait(None);
        let begun = Instant::now();
        s.wait(Some(begun + Duration::from_millis(30)));
        assert!(begun.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn a_close_wakes_a_watcher_and_one_who_comes_later() {
        crate::testing::limit();
        let done = Done::new();
        assert_eq!(done.ended(), None);
        let s = Signal::new();
        done.watch(&s);
        let waiter = {
            let s = s.clone();
            std::thread::spawn(move || s.wait(None))
        };
        done.close();
        done.close();
        waiter.join().unwrap();
        assert_eq!(done.ended(), Some(Ended::Canceled));
        let late = Signal::new();
        done.watch(&late);
        late.wait(None);
    }

    #[test]
    fn a_deadline_ends_the_child_and_not_the_parent() {
        crate::testing::limit();
        let parent = Done::new();
        let child = parent.until(Instant::now());
        assert_eq!(child.ended(), Some(Ended::DeadlineExceeded));
        assert_eq!(parent.ended(), None);
        // The earlier deadline holds, and a close is seen through the child and reported before the deadline.
        let later = child.until(Instant::now() + Duration::from_secs(3600));
        assert_eq!(later.deadline(), child.deadline());
        parent.close();
        assert_eq!(child.ended(), Some(Ended::Canceled));
    }

    #[test]
    fn watchers_that_are_gone_are_forgotten() {
        crate::testing::limit();
        let done = Done::new();
        for _ in 0..100 {
            done.watch(&Signal::new());
        }
        let kept = Signal::new();
        done.watch(&kept);
        assert_eq!(done.ending.lock().unwrap().watchers.len(), 1);
    }
}
