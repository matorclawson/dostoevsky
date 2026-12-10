//! Mirrors `wireserver/pool.go`. Row 11 of the port.

use crate::done::{Done, Signal};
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
    signal: Arc<Signal>,
    /// Called when the bytes have been taken, for a waiter that does not wait in a thread of its own.
    tell: Option<Tell>,
}

/// What a pool calls when it has taken the bytes for a waiter of [`Pool::take_or_wait`]. It is called with the
/// pool's lock held, by whoever gave the bytes back: it may queue something or wake a thread, and must not call
/// the pool.
pub type Tell = Arc<dyn Fn() + Send + Sync>;

impl std::fmt::Debug for Waiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Waiter({}, {:?})", self.n, self.ready)
    }
}

/// A place in a pool's queue, for a waiter that goes on with other things until it is told.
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

    /// Waits for `n` bytes. It gives up, holding nothing, when `done` has ended. With no `done` it never gives
    /// up.
    pub fn take(&self, n: usize, done: Option<&Done>) -> bool {
        let waiter = {
            let mut state = self.state.lock().unwrap();
            if state.waiting.is_empty() && n <= state.free {
                state.free -= n;
                return true;
            }
            let waiter = Arc::new(Waiter {
                n,
                ready: AtomicBool::new(false),
                signal: Signal::new(),
                tell: None,
            });
            state.waiting.push_back(waiter.clone());
            waiter
        };
        if let Some(done) = done {
            done.watch(&waiter.signal);
        }
        loop {
            if waiter.ready.load(Ordering::SeqCst) {
                return true;
            }
            if done.is_some_and(|d| d.ended().is_some()) {
                break;
            }
            waiter.signal.wait(done.and_then(Done::deadline));
        }
        self.leave(&waiter);
        false
    }

    /// Takes a waiter that gives up out of the queue, so that it holds nothing.
    fn leave(&self, waiter: &Arc<Waiter>) {
        let mut state = self.state.lock().unwrap();
        if waiter.ready.load(Ordering::SeqCst) {
            // The bytes were granted as the waiter gave up: they go back.
            state.free += waiter.n;
        } else {
            state.waiting.retain(|other| !Arc::ptr_eq(other, waiter));
        }
        state.grant();
    }

    /// Takes `n` bytes if they are free and nobody waits, and says `None`. Otherwise takes a place in the queue,
    /// in arrival order with those who wait in [`Pool::take`], and what `tell` makes is called when the bytes
    /// have been taken for it, which may be before this returns. The place is asked with [`Pool::granted`]
    /// then, and given up with [`Pool::give_up`] by one who no longer wants the bytes.
    pub fn take_or_wait(&self, n: usize, tell: impl FnOnce() -> Tell) -> Option<Waiting> {
        let mut state = self.state.lock().unwrap();
        if state.waiting.is_empty() && n <= state.free {
            state.free -= n;
            return None;
        }
        let waiter = Arc::new(Waiter {
            n,
            ready: AtomicBool::new(false),
            signal: Signal::new(),
            tell: Some(tell()),
        });
        state.waiting.push_back(waiter.clone());
        Some(Waiting(waiter))
    }

    /// Whether the bytes have been taken for this place. They are the caller's then, and the place is dropped.
    pub fn granted(&self, place: &Waiting) -> bool {
        place.0.ready.load(Ordering::SeqCst)
    }

    /// Leaves the queue holding nothing: bytes that were taken for the place meanwhile go back.
    pub fn give_up(&self, place: Waiting) {
        self.leave(&place.0);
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
            waiter.signal.poke();
            if let Some(tell) = &waiter.tell {
                tell();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Waits until the pool has `waiting` waiters.
    fn until_waiting(pool: &Pool, waiting: usize) {
        let begun = Instant::now();
        while pool.free_and_waiting().1 != waiting {
            assert!(
                begun.elapsed() < Duration::from_secs(10),
                "{:?}",
                pool.free_and_waiting()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn what_is_free_is_taken_at_once_and_given_back() {
        crate::testing::limit();
        let pool = Pool::new(10);
        assert!(pool.take(4, None));
        assert!(pool.take(6, None));
        assert_eq!(pool.free_and_waiting(), (0, 0));
        pool.give(6);
        pool.give(4);
        assert_eq!(pool.free_and_waiting(), (10, 0));
    }

    /// A large request that waits is served before the small ones that came after it, though they would fit.
    #[test]
    fn waiters_are_served_in_arrival_order() {
        crate::testing::limit();
        let pool = Arc::new(Pool::new(11));
        assert!(pool.take(8, None));
        let (served, order) = mpsc::channel();
        let mut threads = Vec::new();
        for (place, n) in [(0, 9usize), (1, 1), (2, 1)] {
            let (taker, served) = (pool.clone(), served.clone());
            threads.push(std::thread::spawn(move || {
                assert!(taker.take(n, None));
                served.send(place).unwrap();
            }));
            until_waiting(&pool, place + 1);
        }
        // Three bytes are free and the small ones would fit, but the large one is first.
        assert!(order.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(pool.free_and_waiting(), (3, 3));
        // Six more make nine: the large one is served, and takes all of it. The small ones still wait.
        pool.give(6);
        assert_eq!(order.recv_timeout(Duration::from_secs(10)), Ok(0));
        assert_eq!(pool.free_and_waiting(), (0, 2));
        pool.give(2);
        let mut rest = [order.recv().unwrap(), order.recv().unwrap()];
        rest.sort_unstable();
        assert_eq!(rest, [1, 2]);
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(pool.free_and_waiting(), (0, 0));
    }

    /// One who gives up holds nothing, leaves the queue, and lets those behind be served.
    #[test]
    fn one_who_gives_up_holds_nothing_and_lets_the_next_through() {
        crate::testing::limit();
        let pool = Arc::new(Pool::new(10));
        assert!(pool.take(8, None));
        let done = Done::new();
        let large = {
            let (pool, done) = (pool.clone(), done.clone());
            std::thread::spawn(move || pool.take(9, Some(&done)))
        };
        until_waiting(&pool, 1);
        let small = {
            let pool = pool.clone();
            std::thread::spawn(move || pool.take(2, None))
        };
        until_waiting(&pool, 2);
        done.close();
        assert!(!large.join().unwrap());
        assert!(small.join().unwrap());
        assert_eq!(pool.free_and_waiting(), (0, 0));
        // One that has ended already: nothing is taken, though it would have to wait only.
        assert!(!pool.take(1, Some(&done)));
        assert_eq!(pool.free_and_waiting(), (0, 0));
    }

    /// One who waits without a thread is told once, in its turn, and one who gives up lets the next through
    /// whether the bytes had been taken for it or not.
    #[test]
    fn one_who_waits_without_a_thread_is_told_in_its_turn() {
        crate::testing::limit();
        let pool = Pool::new(10);
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = |name: &'static str| {
            let told = told.clone();
            move || -> Tell { Arc::new(move || told.lock().unwrap().push(name)) }
        };
        assert!(pool.take_or_wait(8, tell("at once")).is_none());
        let large = pool.take_or_wait(9, tell("large")).unwrap();
        let small = pool.take_or_wait(1, tell("small")).unwrap();
        let last = pool.take_or_wait(1, tell("last")).unwrap();
        assert!(!pool.granted(&large) && !pool.granted(&small));
        assert_eq!(pool.free_and_waiting(), (2, 3));
        // The large one is first, though the small ones would fit.
        pool.give(7);
        assert!(pool.granted(&large) && !pool.granted(&small));
        assert_eq!(*told.lock().unwrap(), ["large"]);
        // One that gives up before its turn leaves the queue; the bytes go to the one behind it.
        pool.give_up(small);
        assert_eq!(pool.free_and_waiting(), (0, 1));
        pool.give(1);
        assert!(pool.granted(&last));
        assert_eq!(*told.lock().unwrap(), ["large", "last"]);
        // One that gives up after the bytes were taken for it gives them back.
        pool.give_up(last);
        pool.give(9);
        assert_eq!(pool.free_and_waiting(), (10, 0));
    }

    #[test]
    fn a_deadline_ends_the_wait() {
        crate::testing::limit();
        let pool = Pool::new(1);
        let begun = Instant::now();
        let done = Done::new().until(begun + Duration::from_millis(40));
        assert!(!pool.take(2, Some(&done)));
        assert!(begun.elapsed() >= Duration::from_millis(40));
        assert_eq!(pool.free_and_waiting(), (1, 0));
        // What is free is taken though the deadline has passed, as in Go, where nothing looks at it then.
        assert!(pool.take(1, Some(&done)));
    }

    /// Many takers of a small pool: every byte comes back and nobody is left waiting.
    #[test]
    fn takers_that_compete_leave_the_pool_whole() {
        crate::testing::limit();
        let pool = Arc::new(Pool::new(7));
        let threads: Vec<_> = (0..16usize)
            .map(|taker| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    for round in 0..200 {
                        let n = 1 + (taker + round) % 7;
                        assert!(pool.take(n, None));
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
