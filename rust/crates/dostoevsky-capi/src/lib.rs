//! Native C interface for the embedded engine. The interface is under construction.

mod handles;

use dostoevsky_core::node::{Cancel, Config, Context, Node};
use handles::Handles;
use std::os::unix::ffi::OsStrExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, OnceLock};

const OK: i32 = 0;
const INVALID: i32 = 1;
const PANIC: i32 = 2;
const OTHER: i32 = 3;
const CLOSED: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DostBytes {
    pub data: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DostTopic {
    pub name: DostBytes,
    pub partitions: i64,
}

fn nodes() -> &'static Handles<Arc<Node>> {
    static TABLE: OnceLock<Handles<Arc<Node>>> = OnceLock::new();
    TABLE.get_or_init(Handles::default)
}

/// The caller must supply a valid readable range for every nonempty slice.
unsafe fn bytes<'a>(value: DostBytes) -> Option<&'a [u8]> {
    if value.len == 0 {
        return Some(&[]);
    }
    if value.data.is_null() || value.len > isize::MAX as usize {
        return None;
    }
    // SAFETY: the foreign caller promises the range is readable for this call.
    Some(unsafe { std::slice::from_raw_parts(value.data, value.len) })
}

fn engine_status(error: &dostoevsky_core::errors::Error) -> i32 {
    match error.code() {
        "invalid" => INVALID,
        "closed" => CLOSED,
        "journal_full" => 5,
        "limit" => 6,
        "owner" => 7,
        "conflict" => 8,
        "expired" => 9,
        "empty" => 10,
        "corrupt_log" => 11,
        "incomplete_backup" => 12,
        "backup_not_durable" => 13,
        "upgrade_required" => 14,
        "segmented_journal" => 15,
        "later_frames" => 16,
        "not_repairable" => 17,
        "exists" => 18,
        "start_conflict" => 19,
        "stale" => 20,
        "missing" => 21,
        _ => OTHER,
    }
}

/// Opens a single-node legacy store. A null topics pointer with count zero requests defaults.
///
/// # Safety
/// Every nonempty input range and `out` must be valid and aligned for this call; the topics
/// range must contain `count` initialized entries. The caller must not mutate them concurrently.
#[no_mangle]
pub unsafe extern "C" fn dost_node_open(
    directory: DostBytes,
    node_name: DostBytes,
    topics: *const DostTopic,
    count: usize,
    out: *mut u64,
) -> i32 {
    guarded(|| {
        if out.is_null()
            || (count > 0 && topics.is_null())
            || count > isize::MAX as usize / std::mem::size_of::<DostTopic>()
        {
            return INVALID;
        }
        // SAFETY: the caller promises each input is readable for this call.
        let (Some(directory), Some(name)) = (unsafe { bytes(directory) }, unsafe { bytes(node_name) }) else {
            return INVALID;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            return INVALID;
        };
        let mut config = Config {
            node: name.to_string(),
            ..Config::default()
        };
        config.nodes.set(vec![name.to_string()]);
        if !topics.is_null() {
            // SAFETY: the caller promises `topics` points to `count` initialized entries.
            let input = unsafe { std::slice::from_raw_parts(topics, count) };
            let mut parsed = Vec::with_capacity(count);
            for topic in input {
                // SAFETY: the caller promises each topic name is a readable range.
                let Some(name) = (unsafe { bytes(topic.name) }) else {
                    return INVALID;
                };
                let Ok(name) = std::str::from_utf8(name) else {
                    return INVALID;
                };
                parsed.push((name.to_string(), topic.partitions));
            }
            config.topics = Some(parsed);
        }
        let path = Path::new(std::ffi::OsStr::from_bytes(directory));
        let node = match Node::open(path, &config) {
            Ok(node) => node,
            Err(error) => return engine_status(&error),
        };
        let Some(id) = nodes().insert(node) else { return OTHER };
        // SAFETY: the caller promises `out` is writable and aligned.
        unsafe { out.write(id) };
        OK
    })
}

/// Removes and closes a node handle. Calls that already retained it remain memory-safe.
#[no_mangle]
pub extern "C" fn dost_node_close(id: u64) -> i32 {
    guarded(|| match nodes().remove(id) {
        Some(node) => node.close().map_or_else(|error| engine_status(&error), |()| OK),
        None => INVALID,
    })
}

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

    fn input(value: &[u8]) -> DostBytes {
        DostBytes {
            data: value.as_ptr(),
            len: value.len(),
        }
    }

    #[test]
    fn c_open_and_close_release_the_store() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-open-{}", std::process::id()));
        let path = input(dir.as_os_str().as_bytes());
        let name = input(b"a");
        let topics = [DostTopic {
            name: input(b"events"),
            partitions: 1,
        }];
        let mut id = 0;
        // SAFETY: all input and output storage remains live and stable for each call.
        assert_eq!(
            unsafe { dost_node_open(path, name, topics.as_ptr(), topics.len(), &mut id) },
            OK
        );
        assert_ne!(id, 0);
        assert_eq!(dost_node_close(id), OK);
        assert_eq!(dost_node_close(id), INVALID);
        let mut reopened = 0;
        // SAFETY: the same storage remains valid and the old node is closed.
        assert_eq!(
            unsafe { dost_node_open(path, name, topics.as_ptr(), topics.len(), &mut reopened) },
            OK
        );
        assert_ne!(id, reopened);
        assert_eq!(dost_node_close(reopened), OK);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn c_open_rejects_null_outputs_and_invalid_ranges() {
        let empty = DostBytes {
            data: std::ptr::null(),
            len: 0,
        };
        // SAFETY: null pointers are expressly accepted as invalid input.
        assert_eq!(
            unsafe { dost_node_open(empty, empty, std::ptr::null(), 0, std::ptr::null_mut()) },
            INVALID
        );
        let mut id = 0;
        let invalid = DostBytes {
            data: std::ptr::null(),
            len: 1,
        };
        // SAFETY: the null, nonempty range is rejected without dereferencing it.
        assert_eq!(
            unsafe { dost_node_open(invalid, empty, std::ptr::null(), 0, &mut id) },
            INVALID
        );
        assert_eq!(id, 0);
    }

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
