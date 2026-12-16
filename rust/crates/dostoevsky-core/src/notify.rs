//! Mirrors `notify.go`.
//!
//! Broadcasts hints after commits. Subscribe before checking the durable predicate. Release after the check or
//! the wait, then subscribe again and check again.

use crate::errors::Result;
use crate::node::limit;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// What one generation of subscribers to a key waits on. Go closes a channel; here a flag is set and a
/// condition announces it.
#[derive(Debug, Default)]
struct Signal {
    fired: Mutex<bool>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct Listeners {
    signal: Option<Arc<Signal>>,
    refs: usize,
}

#[derive(Debug)]
struct Table<K> {
    by_key: HashMap<K, Listeners>,
    count: usize,
    limit: usize,
}

/// Go's `Notifications`.
#[derive(Debug)]
pub struct Notifications<K> {
    table: Arc<Mutex<Table<K>>>,
}

/// One subscription: what Go returns as a channel and a release function. Dropping it releases it.
#[derive(Debug)]
pub struct Subscription<K: Eq + Hash + Clone> {
    signal: Arc<Signal>,
    table: Arc<Mutex<Table<K>>>,
    key: Option<K>,
}

fn held<T>(r: std::result::Result<T, std::sync::PoisonError<T>>) -> T {
    r.unwrap_or_else(|e| e.into_inner())
}

impl<K: Eq + Hash + Clone> Notifications<K> {
    /// Go's `NewNotifications`.
    pub fn new(limit: usize) -> Notifications<K> {
        Notifications {
            table: Arc::new(Mutex::new(Table {
                by_key: HashMap::new(),
                count: 0,
                limit,
            })),
        }
    }

    /// Go's `Subscribe`.
    pub fn subscribe(&self, key: K) -> Result<Subscription<K>> {
        let mut t = held(self.table.lock());
        if t.count >= t.limit {
            return Err(limit());
        }
        let s = t.by_key.entry(key.clone()).or_default();
        let signal = s.signal.get_or_insert_with(Arc::default).clone();
        s.refs += 1;
        t.count += 1;
        Ok(Subscription {
            signal,
            table: self.table.clone(),
            key: Some(key),
        })
    }

    /// Go's `Signal`.
    pub fn signal(&self, key: &K) {
        let mut t = held(self.table.lock());
        if let Some(signal) = t.by_key.get_mut(key).and_then(|s| s.signal.take()) {
            *held(signal.fired.lock()) = true;
            signal.wake.notify_all();
        }
    }
}

impl<K: Eq + Hash + Clone> Subscription<K> {
    /// Whether the key was signalled since this subscription was made.
    pub fn fired(&self) -> bool {
        *held(self.signal.fired.lock())
    }

    /// Waits for the signal for at most `timeout`; true when it came.
    pub fn wait(&self, timeout: Duration) -> bool {
        let fired = held(self.signal.fired.lock());
        *held(self.signal.wake.wait_timeout_while(fired, timeout, |fired| !*fired)).0
    }

    /// Go's release function. A second call does nothing.
    pub fn release(&mut self) {
        let Some(key) = self.key.take() else { return };
        let mut t = held(self.table.lock());
        t.count -= 1;
        if let Some(s) = t.by_key.get_mut(&key) {
            s.refs -= 1;
            if s.refs == 0 {
                t.by_key.remove(&key);
            }
        }
    }
}

impl<K: Eq + Hash + Clone> Drop for Subscription<K> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::Kind;

    #[test]
    fn a_signal_reaches_the_subscribers_of_its_key_and_the_limit_counts_them() {
        crate::testing::limit();
        let n: Notifications<&str> = Notifications::new(3);
        let (a1, mut a2, b) = (
            n.subscribe("a").unwrap(),
            n.subscribe("a").unwrap(),
            n.subscribe("b").unwrap(),
        );
        assert!(n.subscribe("c").unwrap_err().is(Kind::Limit));
        n.signal(&"a");
        assert!(a1.fired() && a2.fired() && !b.fired());
        assert!(a1.wait(Duration::ZERO) && !b.wait(Duration::from_millis(1)));
        // A subscription made after the signal waits for the next one.
        a2.release();
        a2.release();
        let later = n.subscribe("a").unwrap();
        assert!(!later.fired());
        drop((a1, later));
        assert!(
            !held(n.table.lock()).by_key.contains_key("a"),
            "the last release removes the key"
        );
        let waiter = n.subscribe("b").unwrap();
        std::thread::scope(|s| {
            let woke = s.spawn(|| waiter.wait(Duration::from_secs(10)));
            n.signal(&"b");
            assert!(woke.join().unwrap());
        });
    }
}
