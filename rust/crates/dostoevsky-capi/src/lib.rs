//! Native C interface for the embedded engine. The interface is under construction.

mod handles;

use dostoevsky_core::node::{Cancel, Context};
use handles::Handles;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

const OK: i32 = 0;
const INVALID: i32 = 1;
const PANIC: i32 = 2;

struct Cancellation {
    context: Context,
    cancel: Cancel,
}

fn cancellations() -> &'static Handles<Cancellation> {
    static TABLE: OnceLock<Handles<Cancellation>> = OnceLock::new();
    TABLE.get_or_init(Handles::default)
}

fn guarded(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(PANIC)
}

/// Creates a cancellation handle. On success, writes a nonzero ID to `out`.
///
/// # Safety
/// `out` must be null or point to writable, aligned storage for a `u64` for this call.
#[no_mangle]
pub unsafe extern "C" fn dost_cancel_create(out: *mut u64) -> i32 {
    guarded(|| {
        if out.is_null() {
            return INVALID;
        }
        let (context, cancel) = Context::with_cancel();
        let Some(id) = cancellations().insert(Cancellation { context, cancel }) else {
            return INVALID;
        };
        // SAFETY: the caller promises the output pointer is valid and properly aligned.
        unsafe { out.write(id) };
        OK
    })
}

/// Cancels a live handle; cancellation is idempotent and wakes engine operations using its context.
#[no_mangle]
pub extern "C" fn dost_cancel_signal(id: u64) -> i32 {
    guarded(|| match cancellations().get(id) {
        Some(handle) => {
            handle.cancel.cancel();
            OK
        }
        None => INVALID,
    })
}

/// Removes a handle and cancels it; operations that already retained its context remain safe.
#[no_mangle]
pub extern "C" fn dost_cancel_release(id: u64) -> i32 {
    guarded(|| match cancellations().remove(id) {
        Some(handle) => {
            handle.cancel.cancel();
            OK
        }
        None => INVALID,
    })
}

// The future engine entry points use a retained context for the duration of each call.
#[allow(dead_code)]
fn context_for(id: u64) -> Option<Context> {
    if id == 0 {
        Some(Context::background())
    } else {
        cancellations().get(id).map(|handle| handle.context.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_lifetime_and_invalid_handles() {
        let mut id = 0;
        // SAFETY: `id` is valid output storage.
        assert_eq!(unsafe { dost_cancel_create(&mut id) }, OK);
        assert_ne!(id, 0);
        let context = context_for(id).unwrap();
        assert!(context.err().is_ok());
        assert_eq!(dost_cancel_signal(id), OK);
        assert!(context.err().is_err());
        assert_eq!(dost_cancel_signal(id), OK);
        assert_eq!(dost_cancel_release(id), OK);
        assert_eq!(dost_cancel_signal(id), INVALID);
        assert_eq!(dost_cancel_release(id), INVALID);
        // SAFETY: null is explicitly accepted as invalid input.
        assert_eq!(unsafe { dost_cancel_create(std::ptr::null_mut()) }, INVALID);
    }

    #[test]
    fn release_cancels_previously_retained_context() {
        let mut id = 0;
        // SAFETY: `id` is valid output storage.
        assert_eq!(unsafe { dost_cancel_create(&mut id) }, OK);
        let context = context_for(id).unwrap();
        assert_eq!(dost_cancel_release(id), OK);
        assert!(context.err().is_err());
        assert!(context_for(id).is_none());
    }

    #[test]
    fn panic_is_converted_to_status() {
        assert_eq!(guarded(|| panic!("test panic")), PANIC);
    }

    #[test]
    fn signal_interrupts_a_waiting_engine_read() {
        use dostoevsky_core::node::{Config, Node, Partition};
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!("dost-capi-wait-{}", std::process::id()));
        let mut config = Config {
            node: "a".into(),
            ..Config::default()
        };
        config.nodes.set(vec!["a".into()]);
        config.topics = Some(vec![("events".into(), 1)]);
        let node = Node::open(&dir, &config).unwrap();
        let mut id = 0;
        // SAFETY: `id` is valid output storage.
        assert_eq!(unsafe { dost_cancel_create(&mut id) }, OK);
        let context = context_for(id).unwrap();
        let (tx, rx) = mpsc::channel();
        let reader = node.clone();
        let worker = std::thread::spawn(move || {
            let result = reader.read(&context, &Partition::new("events", 0), 0, true);
            tx.send(result.map_err(|error| error.message().to_string())).unwrap();
        });
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        assert_eq!(dost_cancel_signal(id), OK);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err(),
            "context canceled"
        );
        worker.join().unwrap();
        assert_eq!(dost_cancel_release(id), OK);
        node.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
