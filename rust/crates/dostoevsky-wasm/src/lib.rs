//! The two crates without I/O, `dostoevsky-format` and `dostoevsky-wire`, as a WebAssembly module (row 14b).
//!
//! The exports are plain C functions over the module's own memory: no generated glue and no imports, so any
//! WebAssembly host can call them. A caller passes bytes by asking for room ([`dost_alloc`]), writing them
//! there and giving the address and the length; it gives the room back with [`dost_free`]. A function that
//! answers with bytes leaves them in the module's one result buffer, read through [`dost_result_ptr`] and
//! [`dost_result_len`] and valid until the next call. A module instance is used by one caller at a time.
//!
//! Built for `wasm32-unknown-unknown`; the same functions compile for the host, where this crate's tests call them.

use dostoevsky_format::frame3::{self, Frame3Error};
use dostoevsky_format::{base64, crc32c};
use dostoevsky_wire::wire::{self, Error, HEADER_SIZE};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

static RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static FRAME_TYPE: AtomicU32 = AtomicU32::new(0);
static FRAME_SIZE: AtomicU32 = AtomicU32::new(0);

fn result() -> MutexGuard<'static, Vec<u8>> {
    RESULT.lock().unwrap_or_else(|e| e.into_inner())
}

fn answer(bytes: &[u8]) {
    let mut r = result();
    r.clear();
    r.extend_from_slice(bytes);
}

/// The caller's bytes.
///
/// # Safety
///
/// `ptr` must be room of at least `len` bytes that [`dost_alloc`] gave and [`dost_free`] has not taken back, or
/// `len` must be zero.
unsafe fn given<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        return &[];
    }
    // SAFETY: the caller's promise, above.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

// ----- memory -----

/// Room for `len` bytes, to be given back with [`dost_free`] and the same length.
#[no_mangle]
pub extern "C" fn dost_alloc(len: usize) -> *mut u8 {
    let mut room = Vec::<u8>::with_capacity(len.max(1));
    let ptr = room.as_mut_ptr();
    std::mem::forget(room);
    ptr
}

/// Gives back room that [`dost_alloc`] gave.
///
/// # Safety
///
/// `ptr` must come from `dost_alloc(len)` with this `len`, and must not be used or given back again.
#[no_mangle]
pub unsafe extern "C" fn dost_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: the caller's promise: this is the vector `dost_alloc` forgot.
    drop(unsafe { Vec::from_raw_parts(ptr, 0, len.max(1)) });
}

/// Where the bytes of the last answer are. Valid until the next call of any function here.
#[no_mangle]
pub extern "C" fn dost_result_ptr() -> *const u8 {
    result().as_ptr()
}

/// How many bytes the last answer has.
#[no_mangle]
pub extern "C" fn dost_result_len() -> usize {
    result().len()
}

// ----- the format crate -----

/// CRC-32C continued over more bytes: `crc` is the checksum so far, zero at the start.
///
/// # Safety
///
/// `ptr` and `len` as for every function here that takes bytes: room from [`dost_alloc`] holding `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn dost_crc32c(crc: u32, ptr: *const u8, len: usize) -> u32 {
    crc32c::update(crc, unsafe { given(ptr, len) })
}

/// Encodes bytes as base64 text, which is the answer.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_base64_encode(ptr: *const u8, len: usize) {
    answer(base64::encode(unsafe { given(ptr, len) }).as_bytes());
}

/// Decodes base64 text as Go's standard decoder does. Returns 1 and answers with the bytes, or returns 0 for
/// text that is not base64, with an empty answer.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_base64_decode(ptr: *const u8, len: usize) -> u32 {
    let mut out = Vec::new();
    let ok = base64::decode_into(unsafe { given(ptr, len) }, &mut out);
    if !ok {
        out.clear();
    }
    answer(&out);
    u32::from(ok)
}

/// The number a frame verdict is reported as: 0 is success.
fn frame_status(e: &Frame3Error) -> u32 {
    match e {
        Frame3Error::Short => 1,
        Frame3Error::Header => 2,
        Frame3Error::Checksum => 3,
        Frame3Error::Invalid(_) => 4,
        Frame3Error::Limit => 5,
    }
}

/// Writes one frame of type `typ` around a body. Returns 0 and answers with the frame, or the verdict's number
/// (5, the body is longer than a frame holds) and answers with the error's text.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_frame3_append(typ: u32, ptr: *const u8, len: usize) -> u32 {
    let mut out = Vec::new();
    match frame3::append_frame3(&mut out, typ as u8, unsafe { given(ptr, len) }) {
        Ok(()) => {
            answer(&out);
            0
        }
        Err(e) => {
            answer(e.to_string().as_bytes());
            frame_status(&e)
        }
    }
}

/// Checks the frame at the start of the bytes. Returns 0 and answers with the frame's body, its type and its
/// whole size then being [`dost_frame3_type`] and [`dost_frame3_size`]; or returns 1 (the bytes end inside the
/// frame), 2 (the header's check fails), 3 (the body's check fails) or 4 (a header that says something no frame
/// may), answers with the error's text, and leaves the type and the size zero.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_frame3_read(ptr: *const u8, len: usize) -> u32 {
    match frame3::read_frame3(unsafe { given(ptr, len) }) {
        Ok((typ, body, size)) => {
            FRAME_TYPE.store(u32::from(typ), Ordering::Relaxed);
            FRAME_SIZE.store(size as u32, Ordering::Relaxed);
            answer(body);
            0
        }
        Err(e) => {
            FRAME_TYPE.store(0, Ordering::Relaxed);
            FRAME_SIZE.store(0, Ordering::Relaxed);
            answer(e.to_string().as_bytes());
            frame_status(&e)
        }
    }
}

/// The type of the frame the last [`dost_frame3_read`] accepted.
#[no_mangle]
pub extern "C" fn dost_frame3_type() -> u32 {
    FRAME_TYPE.load(Ordering::Relaxed)
}

/// The size, header included, of the frame the last [`dost_frame3_read`] accepted.
#[no_mangle]
pub extern "C" fn dost_frame3_size() -> u32 {
    FRAME_SIZE.load(Ordering::Relaxed)
}

// ----- the wire crate -----

/// The number a wire verdict is reported as: 0 accepted, 1 a protocol error, 2 a frame longer than the maximum,
/// and 256 plus the error code for a well-formed request that is refused with that code.
fn wire_status(v: Result<(), Error>) -> u32 {
    match v {
        Ok(()) => 0,
        Err(Error::Protocol) => 1,
        Err(Error::TooLong) => 2,
        Err(Error::Request(code)) => 256 + u32::from(code.0),
    }
}

/// The verdict on a frame's header, the first ten bytes of a frame from either side.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_wire_header(ptr: *const u8, len: usize) -> u32 {
    wire_status(wire::parse_header(unsafe { given(ptr, len) }).1)
}

/// Decodes one whole frame from a client. Returns the verdict's number; for an accepted frame the answer is the
/// frame encoded again from what was decoded, which is the same bytes. Otherwise the answer is empty.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_wire_request(ptr: *const u8, len: usize) -> u32 {
    let b = unsafe { given(ptr, len) };
    let mut again = Vec::new();
    let (h, header) = wire::parse_header(b);
    let verdict = header.and_then(|()| {
        let (q, verdict) = wire::decode_request(h, &b[HEADER_SIZE..]);
        verdict.and_then(|()| wire::append_request(&mut again, &q))
    });
    if verdict.is_err() {
        again.clear();
    }
    answer(&again);
    wire_status(verdict)
}

/// Decodes one whole frame from a server, as [`dost_wire_request`] does one from a client.
///
/// # Safety
///
/// See [`dost_crc32c`].
#[no_mangle]
pub unsafe extern "C" fn dost_wire_reply(ptr: *const u8, len: usize) -> u32 {
    let b = unsafe { given(ptr, len) };
    let mut again = Vec::new();
    let (h, header) = wire::parse_header(b);
    let verdict = header.and_then(|()| {
        let (p, verdict) = wire::decode_reply(h, &b[HEADER_SIZE..]);
        verdict.and_then(|()| wire::append_reply(&mut again, &p))
    });
    if verdict.is_err() {
        again.clear();
    }
    answer(&again);
    wire_status(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Calls an export the way a WebAssembly host does: room, the bytes, the call, the room given back.
    fn with<T>(bytes: &[u8], call: impl FnOnce(*const u8, usize) -> T) -> (T, Vec<u8>) {
        let room = dost_alloc(bytes.len());
        // SAFETY: the room is at least as long as the bytes, and is given back once.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), room, bytes.len());
            let returned = call(room, bytes.len());
            let answered = std::slice::from_raw_parts(dost_result_ptr(), dost_result_len()).to_vec();
            dost_free(room, bytes.len());
            (returned, answered)
        }
    }

    // One test, because the answer buffer is one: tests in threads would read each other's answers.
    #[test]
    fn the_exports_answer_as_the_crates_do() {
        // The check value of CRC-32C, whole and continued.
        assert_eq!(
            with(b"123456789", |p, n| unsafe { dost_crc32c(0, p, n) }).0,
            0xE306_9283
        );
        let first = with(b"1234", |p, n| unsafe { dost_crc32c(0, p, n) }).0;
        assert_eq!(
            with(b"56789", |p, n| unsafe { dost_crc32c(first, p, n) }).0,
            0xE306_9283
        );
        assert_eq!(with(b"", |p, n| unsafe { dost_crc32c(7, p, n) }).0, 7);

        assert_eq!(with(b"fo", |p, n| unsafe { dost_base64_encode(p, n) }).1, b"Zm8=");
        assert_eq!(
            with(b"Zm8=", |p, n| unsafe { dost_base64_decode(p, n) }),
            (1, b"fo".to_vec())
        );
        assert_eq!(
            with(b"Zm8", |p, n| unsafe { dost_base64_decode(p, n) }),
            (0, Vec::new())
        );

        let (status, frame) = with(b"body", |p, n| unsafe { dost_frame3_append(1, p, n) });
        assert_eq!(status, 0);
        assert_eq!(
            with(&frame, |p, n| unsafe { dost_frame3_read(p, n) }),
            (0, b"body".to_vec())
        );
        assert_eq!((dost_frame3_type(), dost_frame3_size() as usize), (1, frame.len()));
        let (status, text) = with(&frame[..frame.len() - 1], |p, n| unsafe { dost_frame3_read(p, n) });
        assert_eq!((status, text), (1, Frame3Error::Short.to_string().into_bytes()));
        assert_eq!((dost_frame3_type(), dost_frame3_size()), (0, 0));
        let mut damaged = frame.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert_eq!(with(&damaged, |p, n| unsafe { dost_frame3_read(p, n) }).0, 3);

        // A PING and its reply: ten bytes of header, no body.
        let mut ping = Vec::new();
        let q = wire::Request {
            typ: wire::Type::PING,
            request_id: 7,
            ..Default::default()
        };
        wire::append_request(&mut ping, &q).unwrap();
        assert_eq!(with(&ping, |p, n| unsafe { dost_wire_header(p, n) }).0, 0);
        assert_eq!(
            with(&ping, |p, n| unsafe { dost_wire_request(p, n) }),
            (0, ping.clone())
        );
        assert_eq!(with(&ping[..5], |p, n| unsafe { dost_wire_header(p, n) }).0, 1);
        assert_eq!(
            with(&ping[..5], |p, n| unsafe { dost_wire_request(p, n) }),
            (1, Vec::new())
        );
        let mut pong = Vec::new();
        let p = wire::Reply {
            typ: wire::Type::PING_OK,
            request_id: 7,
            ..Default::default()
        };
        wire::append_reply(&mut pong, &p).unwrap();
        assert_eq!(with(&pong, |p, n| unsafe { dost_wire_reply(p, n) }), (0, pong.clone()));
    }
}
