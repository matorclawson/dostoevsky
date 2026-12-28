//! The functions Node calls. Each takes its arguments by position, as `index.js` passes them after it has checked
//! their types, and either returns a value or throws an `Error` whose `code` is the engine's name for what went
//! wrong (`invalid`, `closed`, `conflict`, ...; `other` for everything without a name).

use crate::napi::{self, CallbackInfo, Env, Value};
use crate::plain;
use crate::stores;
use dostoevsky_core::errors::Error;
use dostoevsky_core::node::{self as engine, Context, Node, Partition, Record};
use std::ffi::{c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::Arc;

/// What a call throws.
struct Failure {
    code: String,
    message: String,
    /// Properties of the error beyond its code and message, where no value is `undefined`.
    numbers: Vec<(&'static std::ffi::CStr, Option<u64>)>,
}

impl Failure {
    fn other(message: impl Into<String>) -> Failure {
        Failure {
            code: "other".into(),
            message: message.into(),
            numbers: Vec::new(),
        }
    }
}

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        Failure {
            code: e.code().into(),
            message: e.message().into(),
            numbers: Vec::new(),
        }
    }
}

type Call<T> = Result<T, Failure>;

/// One open store, owned by a JavaScript value. The collector closes a store its program forgot to close.
struct Handle {
    node: Arc<Node>,
}

fn check(status: napi::Status, what: &str) -> Call<()> {
    if status == napi::OK {
        Ok(())
    } else {
        Err(Failure::other(format!("dostoevsky: {what} (Node-API status {status})")))
    }
}

// ----- reading arguments -----
//
// Safety, for every function below that takes `env`: it must be the environment of the call from Node that is
// running, and each value must belong to that call.

unsafe fn arguments<const N: usize>(env: Env, info: CallbackInfo) -> Call<[Value; N]> {
    let mut count = N;
    let mut values = [null_mut(); N];
    // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
    let status = unsafe { napi::napi_get_cb_info(env, info, &mut count, values.as_mut_ptr(), null_mut(), null_mut()) };
    check(status, "the arguments could not be read")?;
    if count < N {
        return Err(Failure::other(format!(
            "dostoevsky: {N} arguments expected, {count} given"
        )));
    }
    Ok(values)
}

unsafe fn string(env: Env, v: Value) -> Call<String> {
    let mut length = 0usize;
    // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
    let status = unsafe { napi::napi_get_value_string_utf8(env, v, null_mut(), 0, &mut length) };
    check(status, "a string was expected")?;
    // Node writes a zero after the text and counts it in the size it is given.
    let mut bytes = vec![0u8; length + 1];
    let mut written = 0usize;
    let status =
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_get_value_string_utf8(env, v, bytes.as_mut_ptr().cast(), bytes.len(), &mut written) };
    check(status, "a string could not be read")?;
    bytes.truncate(written);
    String::from_utf8(bytes).map_err(|_| Failure::other("dostoevsky: a string was not UTF-8"))
}

unsafe fn integer(env: Env, v: Value) -> Call<i64> {
    let mut n = 0i64;
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_get_value_int64(env, v, &mut n) },
        "a number was expected",
    )?;
    Ok(n)
}

unsafe fn boolean(env: Env, v: Value) -> Call<bool> {
    let mut b = false;
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_get_value_bool(env, v, &mut b) },
        "a boolean was expected",
    )?;
    Ok(b)
}

/// `null` and `undefined` are no bytes at all, which the engine keeps apart from an empty value.
unsafe fn bytes(env: Env, v: Value) -> Call<Option<Vec<u8>>> {
    let mut kind = napi::TYPE_UNDEFINED;
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_typeof(env, v, &mut kind) },
        "a value could not be read",
    )?;
    if kind == napi::TYPE_UNDEFINED || kind == napi::TYPE_NULL {
        return Ok(None);
    }
    let mut data: *mut c_void = null_mut();
    let mut length = 0usize;
    // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
    let status = unsafe { napi::napi_get_buffer_info(env, v, &mut data, &mut length) };
    check(status, "a Buffer was expected")?;
    if length == 0 || data.is_null() {
        return Ok(Some(Vec::new()));
    }
    // Safety: Node says `data` holds `length` bytes for as long as the value lives, which is this call at least.
    let held = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) };
    Ok(Some(held.to_vec()))
}

/// The store behind a value `open` made. The caller gets a share of the store and no reference into the box Node
/// holds, so nothing here rests on how long Node keeps that box.
///
/// Node gives out the address in a value of this kind whoever made the value, this addon or another one in the
/// process. The address is read through only if `stores` has it: then it is a box `open` made and `release` has
/// not freed. Anything else, a null address included, is refused as not a store.
unsafe fn node(env: Env, v: Value) -> Call<Arc<Node>> {
    let mut data: *mut c_void = null_mut();
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_get_value_external(env, v, &mut data) },
        "a store was expected",
    )?;
    // SAFETY: `held` runs this only for an address on the list, and holds the list while it runs. `open` puts a
    // box's address there before Node has it, and `release` takes it off before it frees the box, so the address
    // is that of a `Handle` that is alive until this returns.
    stores::held(data.addr(), || Arc::clone(unsafe { &(*data.cast::<Handle>()).node }))
        .ok_or_else(|| Failure::other("dostoevsky: a store was expected"))
}

// ----- making values -----

unsafe fn text(env: Env, s: &str) -> Call<Value> {
    let mut v = null_mut();
    // SAFETY: `env` is the running call's; Node copies `s.len()` bytes from `s`, which are all there.
    let status = unsafe { napi::napi_create_string_utf8(env, s.as_ptr().cast(), s.len(), &mut v) };
    check(status, "a string could not be made")?;
    Ok(v)
}

unsafe fn number(env: Env, n: i64) -> Call<Value> {
    let mut v = null_mut();
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_create_int64(env, n, &mut v) },
        "a number could not be made",
    )?;
    Ok(v)
}

unsafe fn big(env: Env, n: i64) -> Call<Value> {
    let mut v = null_mut();
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_create_bigint_int64(env, n, &mut v) },
        "a BigInt could not be made",
    )?;
    Ok(v)
}

unsafe fn undefined(env: Env) -> Call<Value> {
    let mut v = null_mut();
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_get_undefined(env, &mut v) },
        "undefined could not be made",
    )?;
    Ok(v)
}

unsafe fn buffer(env: Env, b: Option<&[u8]>) -> Call<Value> {
    let mut v = null_mut();
    match b {
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        None => check(unsafe { napi::napi_get_null(env, &mut v) }, "null could not be made")?,
        Some(b) => {
            // SAFETY: `env` is the running call's; Node copies `b.len()` bytes from `b` into a Buffer of its own.
            let status = unsafe { napi::napi_create_buffer_copy(env, b.len(), b.as_ptr().cast(), null_mut(), &mut v) };
            check(status, "a Buffer could not be made")?;
        }
    }
    Ok(v)
}

unsafe fn object(env: Env, members: &[(&CStr, Value)]) -> Call<Value> {
    let mut o = null_mut();
    check(
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        unsafe { napi::napi_create_object(env, &mut o) },
        "an object could not be made",
    )?;
    for (name, value) in members {
        // SAFETY: `env`, `o` and the value are the running call's; a `CStr` ends with the zero Node reads to.
        let status = unsafe { napi::napi_set_named_property(env, o, name.as_ptr(), *value) };
        check(status, "a property could not be set")?;
    }
    Ok(o)
}

unsafe fn record(env: Env, r: &Record) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        object(
            env,
            &[
                (c"topic", text(env, r.topic.as_str())?),
                (c"partition", number(env, r.number)?),
                (c"offset", number(env, r.offset)?),
                (c"key", text(env, r.key.as_str())?),
                (c"value", buffer(env, r.value.get())?),
                (c"id", text(env, r.id.as_str())?),
                (c"time", big(env, plain::unix_nanos(r))?),
            ],
        )
    }
}

// ----- the calls -----

unsafe extern "C" fn release(_env: Env, data: *mut c_void, _hint: *mut c_void) {
    // Off the list first: from here on no call reads through this address.
    if !stores::dismiss(data.addr()) {
        return;
    }
    // Safety: the address was on the list, so `data` is the box `open` gave to Node, and it is freed here only:
    // an address is taken off the list once.
    let handle = unsafe { Box::from_raw(data.cast::<Handle>()) };
    // Closing a closed store is no error, and nobody is left to tell of another one.
    let _ = catch_unwind(AssertUnwindSafe(|| handle.node.close()));
}

/// `open(dir, segmented, config)`: `config` is the JSON of Go's `Config`.
unsafe fn open(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's. The box is given to Node, which gives it back to
    // `release` once; if Node does not take it, it is taken back here and nowhere else.
    unsafe {
        let [dir, segmented, config] = arguments(env, info)?;
        let dir = string(env, dir)?;
        let segmented = boolean(env, segmented)?;
        let config = engine::config_from_json(string(env, config)?.as_bytes())?;
        let opened = if segmented {
            Node::open_segmented(Path::new(&dir), &config)?
        } else {
            Node::open(Path::new(&dir), &config)?
        };
        let cut = opened.truncated();
        let handle = Box::into_raw(Box::new(Handle { node: opened }));
        // On the list before Node has the address, so that every value Node later hands back is known.
        stores::admit(handle.addr());
        let mut store = null_mut();
        let status = napi::napi_create_external(env, handle.cast(), Some(release), null_mut(), &mut store);
        if status != napi::OK {
            // Node did not take the box.
            stores::dismiss(handle.addr());
            let handle = Box::from_raw(handle);
            let _ = handle.node.close();
            check(status, "a store could not be made")?;
        }
        object(
            env,
            &[
                (c"store", store),
                (c"truncatedAt", number(env, cut.at)?),
                (c"truncatedBytes", number(env, cut.bytes)?),
            ],
        )
    }
}

/// `close(store)`.
unsafe fn close(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let [store] = arguments(env, info)?;
        node(env, store)?.close()?;
        undefined(env)
    }
}

/// `publish(store, topic, key, value, id)`.
unsafe fn publish(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let [store, topic, key, value, id] = arguments(env, info)?;
        let n = node(env, store)?;
        let topic = string(env, topic)?;
        let m = engine::Message {
            key: string(env, key)?,
            value: bytes(env, value)?,
            id: string(env, id)?,
        };
        let r = n.publish(&Context::background(), &topic, m)?;
        record(env, &r)
    }
}

/// `read(store, topic, partition, offset)`.
unsafe fn read(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let [store, topic, partition, offset] = arguments(env, info)?;
        let n = node(env, store)?;
        let p = Partition::new(&string(env, topic)?, integer(env, partition)?);
        let r = n.read(&Context::background(), &p, integer(env, offset)?, false)?;
        record(env, &r)
    }
}

/// `position(store, topic, partition, group)`.
unsafe fn position(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let [store, topic, partition, group] = arguments(env, info)?;
        let n = node(env, store)?;
        let p = Partition::new(&string(env, topic)?, integer(env, partition)?);
        let at = n.position(&Context::background(), &p, &string(env, group)?)?;
        object(
            env,
            &[
                (c"next", number(env, at.next)?),
                (c"state", buffer(env, at.state.as_deref())?),
            ],
        )
    }
}

/// `commit(store, topic, partition, group, offset, next, state)`.
unsafe fn commit(env: Env, info: CallbackInfo) -> Call<Value> {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let [store, topic, partition, group, offset, next, state] = arguments(env, info)?;
        let n = node(env, store)?;
        let p = Partition::new(&string(env, topic)?, integer(env, partition)?);
        let group = string(env, group)?;
        let state = bytes(env, state)?;
        n.commit_batch(
            &Context::background(),
            &p,
            &group,
            integer(env, offset)?,
            integer(env, next)?,
            state.as_deref(),
        )?;
        undefined(env)
    }
}

#[cfg(feature = "test-seam")]
mod seam {
    use super::*;
    use dostoevsky_core::seam;

    unsafe fn signed(env: Env, v: Value) -> Call<i64> {
        let (mut n, mut exact) = (0i64, false);
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        let status = unsafe { napi::napi_get_value_bigint_int64(env, v, &mut n, &mut exact) };
        check(status, "a BigInt was expected")?;
        if !exact {
            return Err(Failure::other("dostoevsky: a BigInt outside 64 bits"));
        }
        Ok(n)
    }

    unsafe fn unsigned(env: Env, v: Value) -> Call<u64> {
        let (mut n, mut exact) = (0u64, false);
        // SAFETY: `env` and the values are the running call's (this function's contract); the pointers are to locals.
        let status = unsafe { napi::napi_get_value_bigint_uint64(env, v, &mut n, &mut exact) };
        check(status, "a BigInt was expected")?;
        if !exact {
            return Err(Failure::other("dostoevsky: a BigInt outside 64 bits without a sign"));
        }
        Ok(n)
    }

    /// `fixInputs(start, step, seed)`: the engine's clock and random source, for this process.
    pub(super) unsafe fn fix_inputs(env: Env, info: CallbackInfo) -> Call<Value> {
        // SAFETY: `env` and every value are the running call's, by this function's contract.
        unsafe {
            let [start, step, seed] = arguments(env, info)?;
            seam::fix(signed(env, start)?, signed(env, step)?, unsigned(env, seed)?);
            undefined(env)
        }
    }

    /// `advance(nanoseconds)`.
    pub(super) unsafe fn advance(env: Env, info: CallbackInfo) -> Call<Value> {
        // SAFETY: `env` and every value are the running call's, by this function's contract.
        unsafe {
            let [nanoseconds] = arguments(env, info)?;
            seam::advance(signed(env, nanoseconds)?);
            undefined(env)
        }
    }
}

// ----- from Node to the calls -----

unsafe fn throw(env: Env, f: &Failure) {
    // SAFETY: `env` and every value are the running call's, by this function's contract.
    unsafe {
        let mut pending = false;
        if napi::napi_is_exception_pending(env, &mut pending) == napi::OK && pending {
            // A call into Node already threw: that error is the one the program sees.
            return;
        }
        let (Ok(code), Ok(message)) = (text(env, &f.code), text(env, &f.message)) else {
            return;
        };
        let mut error = null_mut();
        if napi::napi_create_error(env, code, message, &mut error) == napi::OK {
            for (name, value) in &f.numbers {
                if let Some(Ok(value)) = value.map(|n| number(env, n as i64)) {
                    napi::napi_set_named_property(env, error, name.as_ptr(), value);
                }
            }
            napi::napi_throw(env, error);
        }
    }
}

/// Runs one call. Nothing unwinds into Node: a panic is thrown to JavaScript as an error.
unsafe fn run(env: Env, info: CallbackInfo, call: unsafe fn(Env, CallbackInfo) -> Call<Value>) -> Value {
    // SAFETY: `env` and `info` are the running call's, passed on unchanged.
    let outcome = catch_unwind(AssertUnwindSafe(|| unsafe { call(env, info) }));
    let failure = match outcome {
        Ok(Ok(v)) => return v,
        Ok(Err(f)) => f,
        Err(_) => Failure::other("dostoevsky: the engine panicked"),
    };
    // SAFETY: `env` is the running call's.
    unsafe { throw(env, &failure) };
    null_mut()
}

macro_rules! entry {
    ($name:ident, $call:path) => {
        unsafe extern "C" fn $name(env: Env, info: CallbackInfo) -> Value {
            // SAFETY: Node calls this with the environment and the arguments of the call it is making.
            unsafe { run(env, info, $call) }
        }
    };
}

entry!(open_entry, open);
entry!(close_entry, close);
entry!(publish_entry, publish);
entry!(read_entry, read);
entry!(position_entry, position);
entry!(commit_entry, commit);
#[cfg(feature = "test-seam")]
entry!(fix_inputs_entry, seam::fix_inputs);
#[cfg(feature = "test-seam")]
entry!(advance_entry, seam::advance);

/// What Node calls when it loads the library: puts the functions on `exports`.
///
/// # Safety
///
/// Only Node calls this, with the environment of the load and the module's `exports` object.
#[no_mangle]
pub unsafe extern "C" fn napi_register_module_v1(env: Env, exports: Value) -> Value {
    let functions: &[(&CStr, napi::Callback)] = &[
        (c"open", open_entry),
        #[cfg(feature = "sdk18")]
        (c"vault18", vault_entry),
        (c"close", close_entry),
        (c"publish", publish_entry),
        (c"read", read_entry),
        (c"position", position_entry),
        (c"commit", commit_entry),
        #[cfg(feature = "test-seam")]
        (c"fixInputs", fix_inputs_entry),
        #[cfg(feature = "test-seam")]
        (c"advance", advance_entry),
    ];
    for (name, entry) in functions {
        let mut function = null_mut();
        // Safety: `env` and `exports` are the load's, and each name ends with a zero.
        unsafe {
            let made = napi::napi_create_function(
                env,
                name.as_ptr(),
                name.count_bytes(),
                *entry,
                null_mut(),
                &mut function,
            );
            if made != napi::OK || napi::napi_set_named_property(env, exports, name.as_ptr(), function) != napi::OK {
                throw(env, &Failure::other("dostoevsky: the addon could not be registered"));
                return null_mut();
            }
        }
    }
    exports
}

/// The positions two faults carry, under the names Python gives them.
#[cfg(feature = "sdk18")]
fn fault_numbers(fault: dostoevsky_memory::vault18::WalFault) -> Vec<(&'static std::ffi::CStr, Option<u64>)> {
    use dostoevsky_memory::vault18::WalFault;
    match fault {
        WalFault::CorruptWalTail {
            last_verified_seq,
            byte_offset,
        } => vec![
            (c"last_verified_seq", Some(last_verified_seq)),
            (c"byte_offset", Some(byte_offset)),
        ],
        WalFault::WalTruncatedBelowCheckpoint {
            expected_seq,
            observed_seq,
            expected_end,
            observed_bytes,
        } => vec![
            (c"expected_seq", Some(expected_seq)),
            (c"observed_seq", observed_seq),
            (c"expected_end", Some(expected_end)),
            (c"observed_bytes", Some(observed_bytes)),
        ],
        _ => Vec::new(),
    }
}

// A dedicated JS worker owns one compartment. No native addresses cross JS.
#[cfg(feature = "sdk18")]
entry!(vault_entry, vault18);
#[cfg(feature = "sdk18")]
unsafe fn vault18(env: Env, info: CallbackInfo) -> Call<Value> {
    use dostoevsky_memory::vault18::{Compartment, GroupWriter, Next, Stream, Vault};
    // Group writers are shared by name across the process's workers, so that their calls can group.
    static WRITERS: std::sync::Mutex<std::collections::BTreeMap<String, GroupWriter>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    static CLOSING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    thread_local! {static STREAM:std::cell::RefCell<Option<Stream>>=const{std::cell::RefCell::new(None)};}
    thread_local! {static LIVE:std::cell::RefCell<Option<Compartment>>=const{std::cell::RefCell::new(None)};}
    // A fault the engine names gets that name as `error.code`, and its fields in the message.
    let fail = |e: std::io::Error| match dostoevsky_memory::vault18::WalFault::of(&e) {
        Some(fault) => Failure {
            code: fault.code().into(),
            message: format!("{fault:?}"),
            numbers: fault_numbers(fault),
        },
        None => Failure::other(e.to_string()),
    };
    // SAFETY: arguments and values belong to this synchronous Node invocation.
    let [cmd, a, b, c, d] = unsafe { arguments(env, info)? };
    let op = unsafe { string(env, cmd)? };
    if op == "stream" {
        let path = unsafe { string(env, a)? };
        let id = unsafe { string(env, b)? };
        let key = unsafe { bytes(env, c)? }.ok_or_else(|| Failure::other("key"))?;
        let n = unsafe { integer(env, d)? };
        let stream = Vault::open(Path::new(&path))
            .and_then(|v| v.stream(&id, &key, n < 0, n.unsigned_abs()))
            .map_err(fail)?;
        STREAM.with(|l| l.replace(Some(stream)));
        return unsafe { undefined(env) };
    }
    if op == "durabilityScope" {
        let path = unsafe { string(env, a)? };
        let info = Vault::open(Path::new(&path)).and_then(|v| v.info()).map_err(fail)?;
        return unsafe { text(env, info.durability_scope) };
    }
    if op == "release" {
        STREAM.with(|l| l.replace(None));
        return unsafe { undefined(env) };
    }
    if matches!(op.as_str(), "append" | "ack" | "cursor" | "poll" | "uncertain") {
        return STREAM.with(|cell| {
            let mut lock = cell.borrow_mut();
            let s = lock.as_mut().ok_or_else(|| Failure::other("stream closed"))?;
            if op == "uncertain" {
                return unsafe { number(env, s.needs_reconciliation() as i64) };
            }
            if op == "cursor" {
                return unsafe { number(env, s.acknowledged() as i64) };
            }
            if op == "append" {
                let bytes = unsafe { bytes(env, a)? }.ok_or_else(|| Failure::other("batch"))?;
                let seq = s.append_many(&bytes).map_err(fail)?;
                return unsafe { number(env, seq as i64) };
            }
            let seq = unsafe { integer(env, a)? } as u64;
            if op == "ack" {
                s.ack(seq).map_err(fail)?;
                return unsafe { undefined(env) };
            }
            match s.poll(seq).map_err(fail)? {
                Next::Empty => unsafe { undefined(env) },
                Next::Gap(_, end) => unsafe { number(env, end as i64) },
                Next::Batch(b) => unsafe { buffer(env, Some(&b)) },
            }
        });
    }
    if matches!(
        op.as_str(),
        "createNew" | "openExisting" | "open" | "persist" | "volatile" | "rankNew" | "rankExisting"
    ) {
        let path = unsafe { string(env, a)? };
        let id = unsafe { string(env, b)? };
        let key = unsafe { bytes(env, c)? }.ok_or_else(|| Failure::other("key"))?;
        if unsafe { boolean(env, d)? } {
            return Err(Failure::other("plaintext disabled"));
        }
        let live = Vault::open(Path::new(&path))
            .and_then(|v| match op.as_str() {
                "createNew" => v.create_new(&id, &key),
                "openExisting" => v.open_existing(&id, &key),
                "rankNew" => v.ranked_only(&id, &key, true),
                "rankExisting" => v.ranked_only(&id, &key, false),
                _ => v.compartment_with_persistence(
                    &id,
                    &key,
                    match op.as_str() {
                        "persist" => Some(true),
                        "volatile" => Some(false),
                        _ => None,
                    },
                ),
            })
            .map_err(fail)?;
        LIVE.with(|l| l.replace(Some(live)));
        return unsafe { undefined(env) };
    }
    if op == "close" {
        LIVE.with(|l| l.replace(None));
        return unsafe { undefined(env) };
    }
    if op == "put" {
        let data = unsafe { bytes(env, a)? }.ok_or_else(|| Failure::other("batch"))?;
        let n = LIVE
            .with(|l| {
                l.borrow_mut()
                    .as_mut()
                    .ok_or_else(|| std::io::Error::other("closed"))?
                    .put_many(&data)
            })
            .map_err(fail)?;
        return unsafe { number(env, n as i64) };
    }
    if op == "d0" {
        let q = unsafe { string(env, a)? };
        let response = LIVE
            .with(|l| {
                l.borrow_mut()
                    .as_mut()
                    .ok_or_else(|| std::io::Error::other("closed"))?
                    .d0(&q)
            })
            .map_err(fail)?;
        return unsafe { text(env, &response) };
    }
    if op == "search" {
        let q = unsafe { string(env, a)? };
        let k = unsafe { integer(env, b)? };
        let keys = LIVE
            .with(|l| {
                l.borrow()
                    .as_ref()
                    .ok_or_else(|| std::io::Error::other("closed"))?
                    .search(&q, k as usize)
            })
            .map_err(fail)?;
        return unsafe { text(env, &keys.join("\n")) };
    }
    if op == "rankStatus" {
        let status = LIVE
            .with(|l| {
                l.borrow()
                    .as_ref()
                    .map(|v| v.rank_status())
                    .ok_or_else(|| std::io::Error::other("closed"))
            })
            .map_err(fail)?;
        return unsafe { text(env, status) };
    }
    if op == "experimentalPagedRanked" {
        let on = unsafe { boolean(env, a)? };
        LIVE.with(|l| {
            let mut lock = l.borrow_mut();
            let live = lock.as_mut().ok_or_else(|| std::io::Error::other("closed"))?;
            live.experimental_paged_ranked(on);
            Ok::<(), std::io::Error>(())
        })
        .map_err(fail)?;
        return unsafe { undefined(env) };
    }
    if matches!(op.as_str(), "flushRanked" | "scrubRanked") {
        let analyzer = if op == "flushRanked" {
            unsafe { string(env, a)? }
        } else {
            String::new()
        };
        LIVE.with(|l| {
            let mut lock = l.borrow_mut();
            let live = lock.as_mut().ok_or_else(|| std::io::Error::other("closed"))?;
            if op == "flushRanked" {
                live.flush_ranked(&analyzer)
            } else {
                live.scrub_ranked()
            }
        })
        .map_err(fail)?;
        return unsafe { undefined(env) };
    }
    if op == "degradedSlots" {
        let n = LIVE
            .with(|l| {
                l.borrow()
                    .as_ref()
                    .map(|v| v.degraded_slots())
                    .ok_or_else(|| std::io::Error::other("closed"))
            })
            .map_err(fail)?;
        return unsafe { number(env, i64::from(n)) };
    }
    if op == "flush" {
        LIVE.with(|l| {
            l.borrow_mut()
                .as_mut()
                .ok_or_else(|| std::io::Error::other("closed"))?
                .flush()
        })
        .map_err(fail)?;
        return unsafe { undefined(env) };
    }
    if matches!(op.as_str(), "writer" | "writerPut" | "writerFlush" | "writerClose") {
        let name = unsafe { string(env, a)? };
        let writers = || WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        if op == "writer" {
            let mut all = writers();
            if all.contains_key(&name) {
                return Err(Failure::other("writer name in use"));
            }
            let writer = LIVE
                .with(|l| l.borrow_mut().take())
                .ok_or_else(|| std::io::Error::other("closed"))
                .and_then(Compartment::into_writer)
                .map_err(fail)?;
            all.insert(name, writer);
            return unsafe { undefined(env) };
        }
        if op == "writerClose" {
            // One close at a time: a second caller must not find the name gone and return while the first
            // is still releasing the compartment.
            let _closing = CLOSING.lock().unwrap_or_else(|e| e.into_inner());
            let writer = writers().remove(&name);
            if let Some(writer) = writer {
                writer.close();
            }
            return unsafe { undefined(env) };
        }
        // The map is not held over the call, which would keep other workers out of its group.
        let writer = writers().get(&name).cloned().ok_or_else(|| Failure::other("closed"))?;
        if op == "writerFlush" {
            writer.flush().map_err(fail)?;
            return unsafe { undefined(env) };
        }
        let data = unsafe { bytes(env, b)? }.ok_or_else(|| Failure::other("batch"))?;
        let n = writer.put_many(&data).map_err(fail)?;
        return unsafe { number(env, n as i64) };
    }
    Err(Failure::other("unknown operation"))
}
