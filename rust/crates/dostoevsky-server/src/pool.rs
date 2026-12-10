//! Mirrors `wireserver/pool.go`. Row 11 of the port.
//!
//! Go's `take` waits in the goroutine that calls it, until the bytes are there or its context ends. Nothing
//! waits in a thread here: one who cannot have the bytes at once takes a place in the queue and is told when
//! they have been taken for it, and one whose time is up or whose connection has closed gives the place up.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A byte budget. Waiters are served in arrival order, so a large request is not starved by small ones.
#[derive(Debug, Default)]
pub struct Pool {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    free: usize,
    waiting: VecDeque<Arc<Waiter>>,
}

struct Waiter {
    n: usize,
    /// Set with the pool's lock held, when the bytes have been taken for this waiter. Go closes a channel.
    ready: AtomicBool,
    /// Called then.
    tell: Tell,
}

/// What a pool calls when it has taken the bytes for a waiter. It is called with the pool's lock held, by
/// whoever gave the bytes back: it may queue something or wake a thread, and must not call the pool.
pub type Tell = Arc<dyn Fn() + Send + Sync>;

impl std::fmt::Debug for Waiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Waiter({}, {:?})", self.n, self.ready)
    }
}

/// A place in a pool's queue.
#[derive(Debug)]
pub struct Waiting(Arc<Waiter>);

impl Pool {
    pub fn new(free: usize) -> Pool {
        Pool {
            state: Mutex::new(State {
                free,
                waiting: VecDeque::new(),
            }),
        }
    }

    /// Takes `n` bytes if they are free and nobody waits, and says `None`. Otherwise takes a place in the queue,
    /// and what `tell` makes is called when the bytes have been taken for it, which may be before this returns.
    /// The place is asked with [`Pool::granted`] then, and given up with [`Pool::give_up`] by one who no longer
    /// wants the bytes.
    pub fn take_or_wait(&self, n: usize, tell: impl FnOnce() -> Tell) -> Option<Waiting> {
        let mut state = self.state.lock().unwrap();
        if state.waiting.is_empty() && n <= state.free {
            state.free -= n;
            return None;
        }
        let waiter = Arc::new(Waiter {
            n,
            ready: AtomicBool::new(false),
            tell: tell(),
        });
        state.waiting.push_back(waiter.clone());
        Some(Waiting(waiter))
    }

    /// Whether the bytes have been taken for this place. They are the caller's then, and the place is dropped.
    pub fn granted(&self, place: &Waiting) -> bool {
        place.0.ready.load(Ordering::SeqCst)
    }

    /// Leaves the queue holding nothing, and lets those behind be served: bytes that were taken for the place
    /// meanwhile go back.
    pub fn give_up(&self, place: Waiting) {
        let mut state = self.state.lock().unwrap();
        if place.0.ready.load(Ordering::SeqCst) {
            state.free += place.0.n;
        } else {
            state.waiting.retain(|other| !Arc::ptr_eq(other, &place.0));
        }
        state.grant();
    }

    pub fn give(&self, n: usize) {
        let mut state = self.state.lock().unwrap();
        state.free += n;
        state.grant();
    }

    #[cfg(test)]
    fn free_and_waiting(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.free, state.waiting.len())
    }
}

impl State {
    fn grant(&mut self) {
        while self.waiting.front().is_some_and(|w| w.n <= self.free) {
            let waiter = self.waiting.pop_front().unwrap();
            self.free -= waiter.n;
            waiter.ready.store(true, Ordering::SeqCst);
            (waiter.tell)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::done::Signal;

    fn nobody() -> Tell {
        Arc::new(|| {})
    }

    #[test]
    fn what_is_free_is_taken_at_once_and_given_back() {
        crate::testing::limit();
        let pool = Pool::new(10);
        assert!(pool.take_or_wait(4, nobody).is_none());
        assert!(pool.take_or_wait(6, nobody).is_none());
        assert_eq!(pool.free_and_waiting(), (0, 0));
        pool.give(6);
        pool.give(4);
        assert_eq!(pool.free_and_waiting(), (10, 0));
    }

    /// A large request that waits is served before the small ones that came after it, though they would fit;
    /// each is told once, in its turn; and one who gives up holds nothing and lets the next through, whether
    /// the bytes had been taken for it or not.
    #[test]
    fn waiters_are_served_in_arrival_order_and_one_who_gives_up_lets_the_next_through() {
        crate::testing::limit();
        let pool = Pool::new(11);
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = |name: &'static str| {
            let told = told.clone();
            move || -> Tell { Arc::new(move || told.lock().unwrap().push(name)) }
        };
        assert!(pool.take_or_wait(8, tell("at once")).is_none());
        let large = pool.take_or_wait(9, tell("large")).unwrap();
        let small = pool.take_or_wait(1, tell("small")).unwrap();
        let last = pool.take_or_wait(1, tell("last")).unwrap();
        // Three bytes are free and the small ones would fit, but the large one is first.
        assert!(!pool.granted(&large) && !pool.granted(&small) && !pool.granted(&last));
        assert_eq!(pool.free_and_waiting(), (3, 3));
        // Six more make nine: the large one is served, and takes all of it. The small ones still wait.
        pool.give(6);
        assert!(pool.granted(&large) && !pool.granted(&small));
        assert_eq!(*told.lock().unwrap(), ["large"]);
        assert_eq!(pool.free_and_waiting(), (0, 2));
        // One that gives up before its turn leaves the queue, and the byte goes to the one behind it.
        pool.give_up(small);
        assert_eq!(pool.free_and_waiting(), (0, 1));
        pool.give(1);
        assert!(pool.granted(&last));
        assert_eq!(*told.lock().unwrap(), ["large", "last"]);
        // One that gives up after the byte was taken for it gives it back.
        pool.give_up(last);
        assert_eq!(pool.free_and_waiting(), (1, 0));
    }

    /// One that would only have to wait behind another takes a place though its bytes are free.
    #[test]
    fn nobody_passes_one_who_waits() {
        crate::testing::limit();
        let pool = Pool::new(4);
        let large = pool.take_or_wait(5, nobody).unwrap();
        let small = pool.take_or_wait(1, nobody).unwrap();
        assert_eq!(pool.free_and_waiting(), (4, 2));
        pool.give_up(large);
        assert!(pool.granted(&small));
        assert_eq!(pool.free_and_waiting(), (3, 0));
    }

    /// Many takers of a small pool, each of which sleeps until it is told: every byte comes back and nobody is
    /// left waiting.
    #[test]
    fn takers_that_compete_leave_the_pool_whole() {
        crate::testing::limit();
        let pool = Arc::new(Pool::new(7));
        let threads: Vec<_> = (0..16usize)
            .map(|taker| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    let woken = Signal::new();
                    for round in 0..200 {
                        let n = 1 + (taker + round) % 7;
                        let tell = || -> Tell {
                            let woken = woken.clone();
                            Arc::new(move || woken.poke())
                        };
                        if let Some(place) = pool.take_or_wait(n, tell) {
                            while !pool.granted(&place) {
                                woken.wait(None);
                            }
                        }
                        pool.give(n);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(pool.free_and_waiting(), (7, 0));
    }
}
