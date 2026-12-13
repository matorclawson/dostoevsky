//! Native C interface for the embedded engine. The interface is under construction.

mod handles;

use dostoevsky_core::batch::Limits;
use dostoevsky_core::node::{Cancel, Config, Context, Message, Node, Partition, Record, MAX_VALUE};
use handles::Handles;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, OnceLock};

const OK: i32 = 0;
const INVALID: i32 = 1;
const PANIC: i32 = 2;
const OTHER: i32 = 3;
const CLOSED: i32 = 4;
const LIMIT: i32 = 6;
const EMPTY: i32 = 10;
const CANCELLED: i32 = 22;

thread_local! {
    static ERROR_DETAIL: RefCell<String> = const { RefCell::new(String::new()) };
}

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

#[repr(C)]
pub struct DostOwned {
    pub data: *mut u8,
    pub len: usize,
}

#[repr(C)]
pub struct DostRecord {
    pub topic: DostOwned,
    pub partition: i64,
    pub offset: i64,
    pub key: DostOwned,
    pub value: DostOwned,
    pub value_present: u8,
    pub id: DostOwned,
    pub time_ns: i64,
}

#[repr(C)]
pub struct DostPosition {
    pub next: i64,
    pub state: DostOwned,
    pub state_present: u8,
}

#[repr(C)]
pub struct DostPage {
    pub records: *mut DostRecord,
    pub len: usize,
    pub next: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DostFloor {
    pub topic: DostBytes,
    pub partition: i64,
    pub offset: i64,
}

fn owned(value: &[u8]) -> DostOwned {
    if value.is_empty() {
        return DostOwned {
            data: std::ptr::null_mut(),
            len: 0,
        };
    }
    let boxed = value.to_vec().into_boxed_slice();
    let len = boxed.len();
    DostOwned {
        data: Box::into_raw(boxed).cast::<u8>(),
        len,
    }
}

fn record_owned(record: Record) -> DostRecord {
    let value = record.value.get();
    DostRecord {
        topic: owned(record.topic.as_bytes()),
        partition: record.number,
        offset: record.offset,
        key: owned(record.key.as_bytes()),
        value: owned(value.unwrap_or_default()),
        value_present: u8::from(value.is_some()),
        id: owned(record.id.as_bytes()),
        time_ns: record
            .time
            .seconds
            .wrapping_mul(1_000_000_000)
            .wrapping_add(i64::from(record.time.nanoseconds)),
    }
}

/// Frees a buffer produced by `owned` exactly once.
unsafe fn free_owned(buffer: DostOwned) {
    if !buffer.data.is_null() {
        // SAFETY: a caller of the public free function must return an unmodified owned buffer once.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(buffer.data, buffer.len)) });
    }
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
    ERROR_DETAIL.with(|detail| *detail.borrow_mut() = error.message().to_string());
    if error.message() == "context canceled" {
        return CANCELLED;
    }
    match error.code() {
        "invalid" => INVALID,
        "closed" => CLOSED,
        "journal_full" => 5,
        "limit" => LIMIT,
        "owner" => 7,
        "conflict" => 8,
        "expired" => 9,
        "empty" => EMPTY,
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

/// Opens a single-node legacy store. A null topics pointer with count zero supplies a nil topic map.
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
            let mut names = BTreeSet::new();
            for topic in input {
                // SAFETY: the caller promises each topic name is a readable range.
                let Some(name) = (unsafe { bytes(topic.name) }) else {
                    return INVALID;
                };
                let Ok(name) = std::str::from_utf8(name) else {
                    return INVALID;
                };
                if !names.insert(name) {
                    return INVALID;
                }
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

/// Publishes one record. The caller frees the returned record exactly once.
///
/// # Safety
/// All nonempty input ranges and `out` must be valid, aligned and stable for this call.
/// `out` must not contain a live record.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dost_node_publish(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    key: DostBytes,
    value: DostBytes,
    value_present: u8,
    message_id: DostBytes,
    out: *mut DostRecord,
) -> i32 {
    guarded(|| {
        if out.is_null() || value_present > 1 {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        // SAFETY: the caller promises each range is readable and stable during the call.
        let (Some(topic), Some(key), Some(value), Some(message_id)) = (
            unsafe { bytes(topic) },
            unsafe { bytes(key) },
            unsafe { bytes(value) },
            unsafe { bytes(message_id) },
        ) else {
            return INVALID;
        };
        let Ok(topic) = std::str::from_utf8(topic) else {
            return INVALID;
        };
        // Go checks topic, then size, then UTF-8. Check sizes before decoding raw key/ID so an
        // oversized invalid UTF-8 string reports `limit`, without copying an oversized value.
        if key.len() > 4096 || message_id.len() > 256 || (value_present != 0 && value.len() > MAX_VALUE) {
            return node
                .check_publish_topic(topic)
                .map_or_else(|error| engine_status(&error), |()| LIMIT);
        }
        let (Ok(key), Ok(message_id)) = (std::str::from_utf8(key), std::str::from_utf8(message_id)) else {
            return INVALID;
        };
        let message = Message {
            key: key.to_string(),
            value: (value_present != 0).then(|| value.to_vec()),
            id: message_id.to_string(),
        };
        match node.publish(&context, topic, message) {
            Ok(record) => {
                // SAFETY: the caller promises output is valid and contains no live record.
                unsafe { out.write(record_owned(record)) };
                OK
            }
            Err(error) => engine_status(&error),
        }
    })
}

/// Reads one record, optionally waiting for it. `cancel_id` zero uses a background context.
///
/// # Safety
/// The topic range and `out` must be valid, aligned and stable for this call. `out` must not
/// contain a live record; on success the caller must free the returned record exactly once.
#[no_mangle]
pub unsafe extern "C" fn dost_node_read(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    partition: i64,
    offset: i64,
    wait: u8,
    out: *mut DostRecord,
) -> i32 {
    guarded(|| {
        if out.is_null() || wait > 1 {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        // SAFETY: the caller promises the topic range is readable and stable.
        let Some(topic) = (unsafe { bytes(topic) }) else {
            return INVALID;
        };
        let Ok(topic) = std::str::from_utf8(topic) else {
            return INVALID;
        };
        match node.read(&context, &Partition::new(topic, partition), offset, wait != 0) {
            Ok(record) => {
                // SAFETY: the caller promises output storage is valid and does not own a live record.
                unsafe { out.write(record_owned(record)) };
                OK
            }
            Err(error) => engine_status(&error),
        }
    })
}

/// Frees the buffers in one record returned by `dost_node_read`.
///
/// # Safety
/// `record` must point to an unmodified, live record returned by this library, exactly once.
#[no_mangle]
pub unsafe extern "C" fn dost_record_free(record: *mut DostRecord) -> i32 {
    guarded(|| {
        if record.is_null() {
            return INVALID;
        }
        // SAFETY: the caller promises this pointer holds a live owned record.
        let record = unsafe { record.read() };
        // SAFETY: each buffer is the unique unmodified value returned by this library.
        unsafe {
            free_owned(record.topic);
            free_owned(record.key);
            free_owned(record.value);
            free_owned(record.id);
        }
        OK
    })
}

/// Reads a bounded page. On success the caller owns the page and frees it exactly once.
///
/// # Safety
/// The topic range and `out` must be valid, aligned and stable for the call; `out` must not own a live page.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dost_node_read_batch(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    partition: i64,
    offset: i64,
    records: i64,
    byte_limit: i64,
    wait: u8,
    out: *mut DostPage,
) -> i32 {
    guarded(|| {
        if out.is_null() || wait > 1 {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        // SAFETY: the caller promises the topic range is valid and stable.
        let Some(topic) = (unsafe { bytes(topic) }) else {
            return INVALID;
        };
        let Ok(topic) = std::str::from_utf8(topic) else {
            return INVALID;
        };
        match node.read_batch(
            &context,
            &Partition::new(topic, partition),
            offset,
            Limits {
                records,
                bytes: byte_limit,
            },
            wait != 0,
        ) {
            Ok(page) => {
                let entries: Vec<_> = page.records.into_iter().map(record_owned).collect();
                let len = entries.len();
                let records = if len == 0 {
                    std::ptr::null_mut()
                } else {
                    Box::into_raw(entries.into_boxed_slice()).cast::<DostRecord>()
                };
                // SAFETY: the caller promises valid output storage with no live page.
                unsafe {
                    out.write(DostPage {
                        records,
                        len,
                        next: page.next,
                    })
                };
                OK
            }
            Err(error) => engine_status(&error),
        }
    })
}

/// Frees one unmodified page returned by `dost_node_read_batch`.
///
/// # Safety
/// `page` must point to a live returned page, and must be freed exactly once; do not free its records separately.
#[no_mangle]
pub unsafe extern "C" fn dost_page_free(page: *mut DostPage) -> i32 {
    guarded(|| {
        if page.is_null() {
            return INVALID;
        }
        // SAFETY: the caller promises this is a live, unmodified page.
        let page = unsafe { page.read() };
        if !page.records.is_null() {
            // SAFETY: this is the unique array returned by the library with its original length.
            let entries = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(page.records, page.len)) };
            for record in entries.into_vec() {
                // SAFETY: every buffer belongs uniquely to this page.
                unsafe {
                    free_owned(record.topic);
                    free_owned(record.key);
                    free_owned(record.value);
                    free_owned(record.id);
                }
            }
        }
        OK
    })
}

/// Advances retention floors for distinct partitions.
///
/// # Safety
/// A nonnull floors pointer must reference `count` initialized entries; every topic range must be valid and stable.
#[no_mangle]
pub unsafe extern "C" fn dost_node_retain(id: u64, cancel_id: u64, floors: *const DostFloor, count: usize) -> i32 {
    guarded(|| {
        if (count > 0 && floors.is_null()) || count > isize::MAX as usize / std::mem::size_of::<DostFloor>() {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        let input = if count == 0 {
            &[][..]
        } else {
            // SAFETY: the caller promises `count` initialized entries in a valid aligned range.
            unsafe { std::slice::from_raw_parts(floors, count) }
        };
        let mut parsed = BTreeMap::new();
        for floor in input {
            // SAFETY: each topic range is promised valid and stable by the caller.
            let Some(topic) = (unsafe { bytes(floor.topic) }) else {
                return INVALID;
            };
            let Ok(topic) = std::str::from_utf8(topic) else {
                return INVALID;
            };
            if parsed
                .insert(Partition::new(topic, floor.partition), floor.offset)
                .is_some()
            {
                return INVALID;
            }
        }
        node.retain(&context, &parsed)
            .map_or_else(|error| engine_status(&error), |()| OK)
    })
}

/// Reads the committed position. On success, `out` owns a state buffer.
///
/// # Safety
/// Topic/group ranges and `out` must be valid, aligned and stable; `out` must not own a live position.
#[no_mangle]
pub unsafe extern "C" fn dost_node_position(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    partition: i64,
    group: DostBytes,
    out: *mut DostPosition,
) -> i32 {
    guarded(|| {
        if out.is_null() {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        // SAFETY: input ranges are promised valid and stable by the caller.
        let (Some(topic), Some(group)) = (unsafe { bytes(topic) }, unsafe { bytes(group) }) else {
            return INVALID;
        };
        let (Ok(topic), Ok(group)) = (std::str::from_utf8(topic), std::str::from_utf8(group)) else {
            return INVALID;
        };
        match node.position(&context, &Partition::new(topic, partition), group) {
            Ok(position) => {
                let result = DostPosition {
                    next: position.next,
                    state: owned(position.state.as_deref().unwrap_or_default()),
                    state_present: u8::from(position.state.is_some()),
                };
                // SAFETY: output is valid and contains no live position.
                unsafe { out.write(result) };
                OK
            }
            Err(error) => engine_status(&error),
        }
    })
}

/// Frees one unmodified position returned by `dost_node_position`.
///
/// # Safety
/// `position` must point to a live returned position, and must be freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn dost_position_free(position: *mut DostPosition) -> i32 {
    guarded(|| {
        if position.is_null() {
            return INVALID;
        }
        // SAFETY: the caller promises one live position returned by this library.
        let position = unsafe { position.read() };
        // SAFETY: the state is its unique, unmodified owned buffer.
        unsafe { free_owned(position.state) };
        OK
    })
}

/// Commits a half-open range `[offset, next)` and its optional state.
///
/// # Safety
/// All nonempty input ranges must be valid and stable during this call.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dost_node_commit_batch(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    partition: i64,
    group: DostBytes,
    offset: i64,
    next: i64,
    state: DostBytes,
    state_present: u8,
) -> i32 {
    guarded(|| {
        if state_present > 1 {
            return INVALID;
        }
        let (Some(node), Some(context)) = (nodes().get(id), context_for(cancel_id)) else {
            return INVALID;
        };
        // SAFETY: input ranges are promised valid and stable by the caller.
        let (Some(topic), Some(group), Some(state)) = (unsafe { bytes(topic) }, unsafe { bytes(group) }, unsafe {
            bytes(state)
        }) else {
            return INVALID;
        };
        let (Ok(topic), Ok(group)) = (std::str::from_utf8(topic), std::str::from_utf8(group)) else {
            return INVALID;
        };
        node.commit_batch(
            &context,
            &Partition::new(topic, partition),
            group,
            offset,
            next,
            (state_present != 0).then_some(state),
        )
        .map_or_else(|error| engine_status(&error), |()| OK)
    })
}

/// Commits one record and its optional state.
///
/// # Safety
/// All nonempty input ranges must be valid and stable during this call.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn dost_node_commit(
    id: u64,
    cancel_id: u64,
    topic: DostBytes,
    partition: i64,
    group: DostBytes,
    offset: i64,
    state: DostBytes,
    state_present: u8,
) -> i32 {
    guarded(|| {
        // SAFETY: this function has the same input-range contract as `dost_node_commit_batch`.
        unsafe {
            dost_node_commit_batch(
                id,
                cancel_id,
                topic,
                partition,
                group,
                offset,
                offset.wrapping_add(1),
                state,
                state_present,
            )
        }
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
    match catch_unwind(AssertUnwindSafe(|| {
        ERROR_DETAIL.with(|detail| detail.borrow_mut().clear());
        f()
    })) {
        Ok(status) => status,
        Err(_) => {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                ERROR_DETAIL.with(|detail| *detail.borrow_mut() = "panic in C ABI".to_string());
            }));
            PANIC
        }
    }
}

/// Test-only deterministic clock and random source; excluded from the normal library build.
#[cfg(feature = "test-seam")]
#[no_mangle]
pub extern "C" fn dost_test_fix(start: i64, step: i64, seed: u64) -> i32 {
    guarded(|| {
        dostoevsky_core::seam::fix(start, step, seed);
        OK
    })
}

/// Test-only count of readers registered on a node's wait list.
#[cfg(feature = "test-seam")]
#[no_mangle]
pub extern "C" fn dost_test_waiter_count(id: u64) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        nodes().get(id).map_or(0, |node| node.test_waiter_count())
    }))
    .unwrap_or(0)
}

/// Copies the last engine error detail from this native thread into an owned buffer.
///
/// # Safety
/// `out` must be null or valid, aligned writable storage; it must not contain a live owned buffer.
#[no_mangle]
pub unsafe extern "C" fn dost_error_copy(out: *mut DostOwned) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return INVALID;
        }
        let copy = ERROR_DETAIL.with(|detail| owned(detail.borrow().as_bytes()));
        // SAFETY: the caller promises valid output storage without a live owned buffer.
        unsafe { out.write(copy) };
        OK
    })) {
        Ok(status) => status,
        Err(_) => PANIC,
    }
}

/// Frees one standalone buffer returned by `dost_error_copy`.
///
/// # Safety
/// `buffer` must point to one live, unmodified buffer returned by this library, freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn dost_owned_free(buffer: *mut DostOwned) -> i32 {
    guarded(|| {
        if buffer.is_null() {
            return INVALID;
        }
        // SAFETY: caller promises a live, unique standalone owned buffer.
        let buffer = unsafe { buffer.read() };
        // SAFETY: its pointer and length are unmodified and uniquely owned.
        unsafe { free_owned(buffer) };
        OK
    })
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
    fn c_open_rejects_duplicate_topic_names_before_creating_a_store() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-duplicates-{}", std::process::id()));
        let topics = [
            DostTopic {
                name: input(b"events"),
                partitions: 1,
            },
            DostTopic {
                name: input(b"events"),
                partitions: 2,
            },
        ];
        let mut id = 0;
        // SAFETY: all inputs and output storage remain valid for the call.
        assert_eq!(
            unsafe {
                dost_node_open(
                    input(dir.as_os_str().as_bytes()),
                    input(b"a"),
                    topics.as_ptr(),
                    2,
                    &mut id,
                )
            },
            INVALID
        );
        assert_eq!(id, 0);
        assert!(!dir.exists());
    }

    #[test]
    fn c_publish_checks_topic_and_size_before_invalid_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-order-{}", std::process::id()));
        let topic = input(b"events");
        let topics = [DostTopic {
            name: topic,
            partitions: 1,
        }];
        let mut node = 0;
        // SAFETY: all inputs and output storage remain valid for each call.
        assert_eq!(
            unsafe {
                dost_node_open(
                    input(dir.as_os_str().as_bytes()),
                    input(b"a"),
                    topics.as_ptr(),
                    1,
                    &mut node,
                )
            },
            OK
        );
        let bad = vec![0xff; 4097];
        let mut out = std::mem::MaybeUninit::<DostRecord>::uninit();
        // SAFETY: inputs and uninitialized output storage are valid for the call.
        assert_eq!(
            unsafe { dost_node_publish(node, 0, topic, input(&bad), input(b""), 0, input(b""), out.as_mut_ptr()) },
            LIMIT
        );
        // SAFETY: the same storage remains valid; an unknown topic is checked before the size.
        assert_eq!(
            unsafe {
                dost_node_publish(
                    node,
                    0,
                    input(b"unknown"),
                    input(&bad),
                    input(b""),
                    0,
                    input(b""),
                    out.as_mut_ptr(),
                )
            },
            INVALID
        );
        let short_invalid = [0xff];
        let long_valid = vec![b'x'; 4097];
        for (given_topic, key, expected) in [
            (topic, &short_invalid[..], INVALID),
            (input(b"unknown"), &short_invalid[..], INVALID),
            (topic, &long_valid[..], LIMIT),
            (input(b"unknown"), &long_valid[..], INVALID),
        ] {
            // SAFETY: input ranges and output storage remain valid; all calls must refuse without writing output.
            assert_eq!(
                unsafe {
                    dost_node_publish(
                        node,
                        0,
                        given_topic,
                        input(key),
                        input(b""),
                        0,
                        input(b""),
                        out.as_mut_ptr(),
                    )
                },
                expected
            );
        }
        // SAFETY: no previous call initialized `out`, and the topic range remains valid.
        assert_eq!(
            unsafe { dost_node_read(node, 0, topic, 0, 0, 0, out.as_mut_ptr()) },
            EMPTY
        );
        assert_eq!(dost_node_close(node), OK);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn c_read_preserves_nil_and_empty_and_frees_owned_results() {
        use dostoevsky_core::node::Message;
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-read-{}", std::process::id()));
        let path = input(dir.as_os_str().as_bytes());
        let name = input(b"a");
        let topic = input(b"events");
        let topics = [DostTopic {
            name: topic,
            partitions: 1,
        }];
        let mut id = 0;
        // SAFETY: input and output storage is valid and stable for the call.
        assert_eq!(
            unsafe { dost_node_open(path, name, topics.as_ptr(), topics.len(), &mut id) },
            OK
        );
        let node = nodes().get(id).unwrap();
        for value in [None, Some(Vec::new())] {
            node.publish(
                &Context::background(),
                "events",
                Message {
                    value,
                    ..Message::default()
                },
            )
            .unwrap();
        }
        for offset in 0..2 {
            let mut record = std::mem::MaybeUninit::<DostRecord>::uninit();
            // SAFETY: output is uninitialized valid storage; topic bytes remain live.
            assert_eq!(
                unsafe { dost_node_read(id, 0, topic, 0, offset, 0, record.as_mut_ptr()) },
                OK
            );
            // SAFETY: a successful read initialized the record.
            let mut record = unsafe { record.assume_init() };
            assert_eq!(record.offset, offset);
            assert_eq!(record.value_present, offset as u8);
            assert_eq!(record.value.len, 0);
            // SAFETY: the record was returned by this library and has not been freed or modified.
            assert_eq!(unsafe { dost_record_free(&mut record) }, OK);
        }
        assert_eq!(dost_node_close(id), OK);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn returned_record_remains_owned_after_node_close() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-owned-{}", std::process::id()));
        let topic = input(b"events");
        let topics = [DostTopic {
            name: topic,
            partitions: 1,
        }];
        let mut node = 0;
        // SAFETY: all ranges and output storage are valid for the call.
        assert_eq!(
            unsafe {
                dost_node_open(
                    input(dir.as_os_str().as_bytes()),
                    input(b"a"),
                    topics.as_ptr(),
                    1,
                    &mut node,
                )
            },
            OK
        );
        let mut out = std::mem::MaybeUninit::<DostRecord>::uninit();
        // SAFETY: byte ranges and uninitialized output storage are valid for the call.
        assert_eq!(
            unsafe {
                dost_node_publish(
                    node,
                    0,
                    topic,
                    input(b"key"),
                    input(b"value"),
                    1,
                    input(b"id"),
                    out.as_mut_ptr(),
                )
            },
            OK
        );
        // SAFETY: successful publication initialized the record.
        let mut record = unsafe { out.assume_init() };
        assert_eq!(dost_node_close(node), OK);
        // SAFETY: the record owns these buffers until the free call below.
        let value = unsafe { std::slice::from_raw_parts(record.value.data, record.value.len) };
        assert_eq!(value, b"value");
        // SAFETY: the record is unmodified and still owns its buffers.
        assert_eq!(unsafe { dost_record_free(&mut record) }, OK);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn returned_page_and_position_survive_node_close() {
        use std::os::unix::ffi::OsStrExt;

        let dir = std::env::temp_dir().join(format!("dost-capi-page-{}", std::process::id()));
        let topic = input(b"events");
        let topics = [DostTopic {
            name: topic,
            partitions: 1,
        }];
        let mut node = 0;
        // SAFETY: inputs and output storage remain valid for the call.
        assert_eq!(
            unsafe {
                dost_node_open(
                    input(dir.as_os_str().as_bytes()),
                    input(b"a"),
                    topics.as_ptr(),
                    1,
                    &mut node,
                )
            },
            OK
        );
        let mut record = std::mem::MaybeUninit::<DostRecord>::uninit();
        // SAFETY: ranges and uninitialized output storage are valid for the call.
        assert_eq!(
            unsafe {
                dost_node_publish(
                    node,
                    0,
                    topic,
                    input(b""),
                    input(b"value"),
                    1,
                    input(b""),
                    record.as_mut_ptr(),
                )
            },
            OK
        );
        // SAFETY: successful publication initialized this record.
        let mut record = unsafe { record.assume_init() };
        // SAFETY: the record is live, unmodified and uniquely owned here.
        assert_eq!(unsafe { dost_record_free(&mut record) }, OK);
        // SAFETY: input ranges remain valid for the call.
        assert_eq!(
            unsafe { dost_node_commit(node, 0, topic, 0, input(b"g"), 0, input(b"state"), 1) },
            OK
        );
        let mut page = std::mem::MaybeUninit::<DostPage>::uninit();
        let mut position = std::mem::MaybeUninit::<DostPosition>::uninit();
        // SAFETY: input ranges and uninitialized output storage are valid for each call.
        assert_eq!(
            unsafe { dost_node_read_batch(node, 0, topic, 0, 0, 10, 1024, 0, page.as_mut_ptr()) },
            OK
        );
        // SAFETY: input ranges and uninitialized output storage are valid for the call.
        assert_eq!(
            unsafe { dost_node_position(node, 0, topic, 0, input(b"g"), position.as_mut_ptr()) },
            OK
        );
        // SAFETY: both successful calls initialized their outputs.
        let (mut page, mut position) = unsafe { (page.assume_init(), position.assume_init()) };
        assert_eq!(dost_node_close(node), OK);
        assert_eq!(page.len, 1);
        // SAFETY: the page owns its record array and buffers until the free call.
        let record = unsafe { &*page.records };
        // SAFETY: the page owns the record value and the position owns its state.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(record.value.data, record.value.len) },
            b"value"
        );
        // SAFETY: the position owns its state until the free call.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(position.state.data, position.state.len) },
            b"state"
        );
        // SAFETY: both objects are live, unmodified and uniquely owned here.
        assert_eq!(unsafe { dost_page_free(&mut page) }, OK);
        // SAFETY: the position has not been freed or modified.
        assert_eq!(unsafe { dost_position_free(&mut position) }, OK);
        std::fs::remove_dir_all(dir).unwrap();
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
    fn error_detail_is_owned_and_thread_local() {
        let ready = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers: Vec<_> = ["first error", "second error"]
            .into_iter()
            .map(|message| {
                let ready = std::sync::Arc::clone(&ready);
                std::thread::spawn(move || {
                    assert_eq!(
                        guarded(|| engine_status(&dostoevsky_core::errors::Error::other(message))),
                        OTHER
                    );
                    // Both threads set different errors before either copies its detail.
                    ready.wait();
                    let mut out = std::mem::MaybeUninit::<DostOwned>::uninit();
                    // SAFETY: `out` is valid uninitialized output storage.
                    assert_eq!(unsafe { dost_error_copy(out.as_mut_ptr()) }, OK);
                    // SAFETY: success initialized the owned buffer.
                    let mut out = unsafe { out.assume_init() };
                    // Another ABI call clears the thread-local detail, not the owned copy.
                    assert_eq!(dost_cancel_signal(0), INVALID);
                    // SAFETY: the nonempty buffer is owned by this thread until freed below.
                    let bytes = unsafe { std::slice::from_raw_parts(out.data, out.len) };
                    assert_eq!(bytes, message.as_bytes());
                    // SAFETY: the buffer is live, unmodified and uniquely owned.
                    assert_eq!(unsafe { dost_owned_free(&mut out) }, OK);
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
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

    #[test]
    fn one_cancellation_ends_multiple_c_reads() {
        use std::os::unix::ffi::OsStrExt;
        use std::sync::{mpsc, Arc, Barrier};
        use std::time::Duration;

        const READERS: usize = 16;
        let dir = std::env::temp_dir().join(format!("dost-capi-many-{}", std::process::id()));
        let path = input(dir.as_os_str().as_bytes());
        let name = input(b"a");
        let topics = [DostTopic {
            name: input(b"events"),
            partitions: 1,
        }];
        let mut node = 0;
        let mut cancel = 0;
        // SAFETY: all ranges and output storage are valid for their calls.
        assert_eq!(
            unsafe { dost_node_open(path, name, topics.as_ptr(), topics.len(), &mut node) },
            OK
        );
        // SAFETY: `cancel` is valid output storage.
        assert_eq!(unsafe { dost_cancel_create(&mut cancel) }, OK);
        let ready = Arc::new(Barrier::new(READERS + 1));
        let (tx, rx) = mpsc::channel();
        let mut workers = Vec::new();
        for _ in 0..READERS {
            let ready = Arc::clone(&ready);
            let tx = tx.clone();
            workers.push(std::thread::spawn(move || {
                let topic = input(b"events");
                let mut out = std::mem::MaybeUninit::<DostRecord>::uninit();
                ready.wait();
                // SAFETY: static topic bytes and the output storage remain valid for the call.
                let status = unsafe { dost_node_read(node, cancel, topic, 0, 0, 1, out.as_mut_ptr()) };
                tx.send(status).unwrap();
            }));
        }
        drop(tx);
        ready.wait();
        assert_eq!(dost_cancel_signal(cancel), OK);
        for _ in 0..READERS {
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), CANCELLED);
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(dost_cancel_release(cancel), OK);
        assert_eq!(dost_node_close(node), OK);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
