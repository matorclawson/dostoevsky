//! What the server uses of Go's channels and of the two ways a `context.Context` ends: a wake-up that a thread
//! sleeps on, and the names of the two ends. No Go file is mirrored.

use std::sync::{Arc, Condvar, Mutex};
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

/// Why a context has ended. Go's `context.Canceled` and `context.DeadlineExceeded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Canceled,
    DeadlineExceeded,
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
    fn a_poke_wakes_one_who_waits() {
        crate::testing::limit();
        let s = Signal::new();
        let waiter = {
            let s = s.clone();
            std::thread::spawn(move || s.wait(None))
        };
        std::thread::sleep(Duration::from_millis(20));
        s.poke();
        waiter.join().unwrap();
    }
}
