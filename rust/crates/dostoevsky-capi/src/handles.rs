//! Handle table: in-flight operations retain their objects even when another thread releases a handle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

struct State<T> {
    next: u64,
    values: HashMap<u64, Arc<T>>,
}

pub(crate) struct Handles<T>(Mutex<State<T>>);

impl<T> Default for Handles<T> {
    fn default() -> Self {
        Self(Mutex::new(State {
            next: 1,
            values: HashMap::new(),
        }))
    }
}

impl<T> Handles<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Zero is reserved for invalid handles. Never reuse an ID, including after removal.
    pub(crate) fn insert(&self, value: T) -> Option<u64> {
        let mut state = self.lock();
        let id = state.next;
        state.next = id.checked_add(1)?;
        state.values.insert(id, Arc::new(value));
        Some(id)
    }

    pub(crate) fn get(&self, id: u64) -> Option<Arc<T>> {
        self.lock().values.get(&id).cloned()
    }

    pub(crate) fn remove(&self, id: u64) -> Option<Arc<T>> {
        self.lock().values.remove(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_core::node::Context;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn removed_handles_are_not_reused_and_inflight_clones_survive() {
        let table = Handles::default();
        let first = table.insert(42).unwrap();
        let inflight = table.get(first).unwrap();
        assert_eq!(*table.remove(first).unwrap(), 42);
        assert!(table.get(first).is_none());
        assert_eq!(*inflight, 42);
        assert_ne!(table.insert(43).unwrap(), first);
        assert!(table.get(0).is_none());
    }

    #[test]
    fn concurrent_cancel_reaches_retained_context_after_handle_removal() {
        let table = Arc::new(Handles::default());
        let (context, cancel) = Context::with_cancel();
        let id = table.insert(cancel).unwrap();
        let inflight = table.get(id).unwrap();
        let ready = Arc::new(Barrier::new(2));
        let other = Arc::clone(&ready);
        let worker = thread::spawn(move || {
            other.wait();
            inflight.cancel();
        });
        drop(table.remove(id).unwrap());
        ready.wait();
        worker.join().unwrap();
        assert!(context.err().is_err());
        assert!(table.get(id).is_none());
    }
}
