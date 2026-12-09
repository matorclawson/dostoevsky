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

#[derive(Debug)]
struct Waiter {
    n: usize,
    /// Set with the pool's lock held, when the bytes have been taken for this waiter. Go closes a channel.
    ready: AtomicBool,
    signal: Arc<Signal>,
}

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
        let mut state = self.state.lock().unwrap();
        if waiter.ready.load(Ordering::SeqCst) {
            // The bytes were granted as the waiter gave up: they go back.
            state.free += n;
        } else {
            state.waiting.retain(|other| !Arc::ptr_eq(other, &waiter));
        }
        state.grant();
        false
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
