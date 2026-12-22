//! HTTP/1.1 over the server's sockets: the part of Go's `net/http` that the gateway and the mesh of peers run
//! on. There is no Go file for it. A server reads requests and hands each to a `Handler`; a client makes one
//! POST. Both follow what Go's server and client put on the wire for these handlers. They are not a general
//! HTTP library: no TLS, no HTTP/2, no compression, and a response is whole before its first byte is written.

use crate::sock::{timed_out, wait_for_any, Accepted, Listener, Pending, Sock};
use crate::tls::Tls;
use dostoevsky_core::errors::Error as StoreError;
use dostoevsky_core::gohttp::{Answered, BodyError, Client, Handler, Request, Response};
use dostoevsky_core::node::{Cancel, Context};
use std::collections::BTreeMap;
use std::io;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Go's `DefaultMaxHeaderBytes`, and the slack its server adds.
const MAX_HEAD: usize = (1 << 20) + 4096;

/// The longest line of a body in chunks, with its end, and the most that trailers take: what Go's reader holds.
const MAX_CHUNK_LINE: usize = 4096;

/// What Go's server reads of a body the handler left, to keep the connection, before it closes it instead.
const MAX_DRAIN: usize = 256 << 10;
/// The bytes Go's writer of a response holds before it writes: `bufferBeforeChunkingSize`.
const BUFFERED: usize = 2048;
/// How often a dial, a write or a read that a context may end looks at the context. Go is told of a context's
/// end at once; a call here ends within this of it.
const LOOK: Duration = Duration::from_millis(200);
/// The longest the client's dial may take, the finding of the address with it: the `Timeout` of the dialer of
/// Go's default transport, which is the one Go's mesh calls through when it is given no other.
const DIAL: Duration = Duration::from_secs(30);
/// The least an address is given of a dial's time while more addresses follow: Go's `partialDeadline`.
const DIAL_SHARE: Duration = Duration::from_secs(2);
/// The connections a server serves at one time unless it is told another number. Go's server has no such
/// number; a connection costs it a goroutine, and costs this one a thread.
pub const MAX_CONNECTIONS: usize = 1024;
/// The head Go's server writes before the text of an error of its own.
const ERROR_HEADERS: &str = "\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n";

/// The server's time-outs. Go's `ReadHeaderTimeout`, `ReadTimeout`, `WriteTimeout` and `IdleTimeout`.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    pub read_header: Duration,
    pub read: Duration,
    pub write: Duration,
    pub idle: Duration,
}

/// Go's `http.StatusText`, for the codes these handlers and the server use.
pub fn status_text(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        200 => "OK",
        204 => "No Content",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Request Entity Too Large",
        417 => "Expectation Failed",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        507 => "Insufficient Storage",
        _ => "",
    }
}

/// The time as Go's `http.TimeFormat` writes it: `Mon, 02 Jan 2006 15:04:05 GMT`.
pub fn http_date(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, of_day) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // The civil date of a count of days, by eras of 400 years that begin on a first of March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(month - 1) as usize];
    format!(
        "{weekday}, {day:02} {name} {year:04} {:02}:{:02}:{:02} GMT",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

fn late() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")
}

fn bad(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.to_string())
}

/// Bytes read from a socket and not yet used, and the reading of more.
struct Wire<'a> {
    sock: &'a Sock,
    buf: Vec<u8>,
    /// The instant every read must end by.
    by: Instant,
    /// A context whose end ends a read.
    ctx: Option<&'a Context>,
}

impl Wire<'_> {
    /// Reads more into the buffer. `Ok(0)` is the end of the connection.
    fn more(&mut self) -> io::Result<usize> {
        let mut chunk = [0u8; 16 << 10];
        loop {
            if let Some(Err(e)) = self.ctx.map(Context::err) {
                return Err(io::Error::other(e.message().to_string()));
            }
            let left = self.by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(late());
            }
            let wait = if self.ctx.is_some() { left.min(LOOK) } else { left };
            match self.sock.read_within(&mut chunk, wait) {
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(n);
                }
                Err(e) if timed_out(&e) && self.ctx.is_some() => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// One line with its end, which is a line feed. `None` when the line and what was read before it are longer
    /// than `budget`.
    fn raw_line(&mut self, budget: &mut usize) -> io::Result<Option<Vec<u8>>> {
        let mut seen = 0;
        loop {
            if let Some(at) = self.buf[seen..].iter().position(|b| *b == b'\n') {
                let end = seen + at;
                if end + 1 > *budget {
                    return Ok(None);
                }
                *budget -= end + 1;
                return Ok(Some(self.buf.drain(..=end).collect()));
            }
            seen = self.buf.len();
            if seen > *budget {
                return Ok(None);
            }
            if self.more()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    /// One line without its end, which is a line feed with or without a carriage return before it. `None` when
    /// the line and what was read before it are longer than `budget`.
    fn line(&mut self, budget: &mut usize) -> io::Result<Option<Vec<u8>>> {
        Ok(self.raw_line(budget)?.map(|mut line| {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            line
        }))
    }

    /// One line of a body in chunks without its end, which is a carriage return and a line feed and nothing
    /// else: a line feed alone is refused, and so is a carriage return anywhere before the end. Go's
    /// `readChunkLine`, which reads no more than 4096 bytes for a line.
    fn chunk_line(&mut self) -> io::Result<Vec<u8>> {
        let mut budget = MAX_CHUNK_LINE;
        let Some(mut line) = self.raw_line(&mut budget)? else {
            return Err(bad("header line too long"));
        };
        match line.iter().position(|b| *b == b'\r') {
            None => Err(bad("chunked line ends with bare LF")),
            Some(at) if at + 2 != line.len() => Err(bad("invalid CR in chunked line")),
            Some(at) => {
                line.truncate(at);
                Ok(line)
            }
        }
    }

    /// Reads until `n` bytes are held, or fewer at the end of the connection.
    fn fill(&mut self, n: usize) -> io::Result<()> {
        while self.buf.len() < n {
            if self.more()? == 0 {
                break;
            }
        }
        Ok(())
    }

    /// What follows the last chunk, to the empty line; nobody reads the trailers. Go's `readTrailer`: an empty
    /// line at once ends with a carriage return and a line feed. Anything else is read as headers are, and only
    /// when an empty line that ends so, after a line that ends so, is within the 4096 bytes Go's reader holds.
    fn trailers(&mut self) -> io::Result<()> {
        self.fill(2)?;
        if self.buf.len() < 2 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if self.buf.starts_with(b"\r\n") {
            self.buf.drain(..2);
            return Ok(());
        }
        loop {
            let held = self.buf.len().min(MAX_CHUNK_LINE);
            if self.buf[..held].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if self.buf.len() >= MAX_CHUNK_LINE {
                return Err(bad("suspiciously long trailer after chunked body"));
            }
            if self.more()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        let mut budget = MAX_CHUNK_LINE;
        if read_headers(self, &mut budget)?.is_err() {
            return Err(bad("malformed trailer"));
        }
        Ok(())
    }

    /// Up to `n` bytes, fewer only at the end of the connection.
    fn take(&mut self, n: usize) -> io::Result<Vec<u8>> {
        self.fill(n)?;
        let n = n.min(self.buf.len());
        Ok(self.buf.drain(..n).collect())
    }
}

/// How a message's body is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// This many bytes are still to be read.
    Length(usize),
    /// Chunks; `true` once the last one and the trailers have been read.
    Chunked(bool),
    /// A response with neither: the body is what comes before the connection ends.
    ToEnd,
}

/// Reads up to `limit` + 1 bytes of a body, and says whether all of it has been read.
fn read_body(wire: &mut Wire<'_>, framing: &mut Framing, limit: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    // What the lines of chunks have cost beyond what Go allows a sender.
    let mut excess: u64 = 0;
    let room = |have: usize| limit + 1 - have;
    loop {
        if out.len() > limit {
            return Ok(out);
        }
        match framing {
            Framing::Length(0) | Framing::Chunked(true) => return Ok(out),
            Framing::Length(left) => {
                let got = wire.take((*left).min(room(out.len())))?;
                if got.is_empty() {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= got.len();
                out.extend_from_slice(&got);
            }
            Framing::ToEnd => {
                let got = wire.take(room(out.len()))?;
                if got.is_empty() {
                    *framing = Framing::Length(0);
                }
                out.extend_from_slice(&got);
            }
            Framing::Chunked(false) => {
                let line = wire.chunk_line()?;
                excess += line.len() as u64 + 2;
                // The size in hexadecimal, with spaces and tabs after it but none before, and after a semicolon
                // what nobody reads. Go takes the spaces off the line's end before it looks for the semicolon.
                let mut digits = line.as_slice();
                while let [rest @ .., b' ' | b'\t'] = digits {
                    digits = rest;
                }
                let digits = digits.split(|b| *b == b';').next().unwrap_or_default();
                let size = std::str::from_utf8(digits)
                    .ok()
                    .filter(|d| !d.is_empty() && d.len() <= 16 && d.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|d| usize::from_str_radix(d, 16).ok())
                    .ok_or_else(|| bad("invalid chunk size"))?;
                if size == 0 {
                    wire.trailers()?;
                    *framing = Framing::Chunked(true);
                    continue;
                }
                // Go counts what a sender spends on lines over sixteen bytes a chunk and twice the chunk, and
                // refuses a body that has spent sixteen kibibytes so.
                excess = excess.saturating_sub((size as u64).saturating_mul(2).saturating_add(16));
                if excess > 16 << 10 {
                    return Err(bad("chunked encoding contains too much non-data"));
                }
                // A chunk is read whole or the reading stops above the limit.
                let mut left = size;
                while left > 0 && out.len() <= limit {
                    let got = wire.take(left.min(room(out.len())))?;
                    if got.is_empty() {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    left -= got.len();
                    out.extend_from_slice(&got);
                }
                if left > 0 {
                    return Ok(out);
                }
                // After a chunk, a carriage return and a line feed and nothing else.
                let end = wire.take(2)?;
                if end.len() < 2 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                if end != b"\r\n" {
                    return Err(bad("malformed chunked encoding"));
                }
            }
        }
    }
}

/// A header's name as it is looked up: in lower case.
fn lower(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_ascii_lowercase()
}

/// One of Go's token characters, of which a method and a header's name are made.
fn token_byte(b: &u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b)
}

fn token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(token_byte)
}

/// Whether a `Host` header holds only bytes a host may. Go's `httpguts.ValidHostHeader`.
fn valid_host(host: &[u8]) -> bool {
    host.iter()
        .all(|b| b.is_ascii_alphanumeric() || b"!$%&()*+,-.:;=[']_~".contains(b))
}

/// Headers by their names in lower case, each with its values in the order they came.
type Headers = BTreeMap<String, Vec<Vec<u8>>>;

/// Reads header lines to the empty one. A line that begins with a space or a tab continues the one before.
///
/// Go reads them in two places, and this keeps the two apart. Its reader of lines (`textproto`) refuses a name
/// that is empty or holds a byte no name may, other than a space, and a value with a control byte other than a
/// tab: `Malformed`. A name with a space in it that reader lets through, and Go's server refuses it later, after
/// its other checks of the head: the second value returned says there was one.
fn read_headers(wire: &mut Wire<'_>, budget: &mut usize) -> io::Result<Result<(Headers, bool, bool), HeadFault>> {
    let mut spaced = false;
    let mut folded = false;
    let mut headers: Vec<(String, Vec<u8>)> = Vec::new();
    loop {
        let Some(line) = wire.line(budget)? else {
            return Ok(Err(HeadFault::TooLarge));
        };
        if line.is_empty() {
            break;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            folded = true;
            let Some(last) = headers.last_mut() else {
                return Ok(Err(HeadFault::Malformed));
            };
            last.1.push(b' ');
            last.1.extend_from_slice(line.trim_ascii());
            continue;
        }
        let Some(colon) = line.iter().position(|b| *b == b':') else {
            return Ok(Err(HeadFault::Malformed));
        };
        let raw_value = &line[colon + 1..];
        // Record controls before generic HTTP whitespace normalization. A
        // security lookup must not accept a value whose raw syntax was lost.
        folded |= raw_value.iter().any(|b| *b < b' ' || *b == 0x7f);
        let (name, value) = (&line[..colon], raw_value.trim_ascii());
        if name.is_empty() || !name.iter().all(|b| token_byte(b) || *b == b' ') {
            return Ok(Err(HeadFault::Malformed));
        }
        spaced |= name.contains(&b' ');
        headers.push((lower(name), value.to_vec()));
    }
    let mut by_name = Headers::new();
    for (name, value) in headers {
        if value.iter().any(|b| (*b < b' ' && *b != b'\t') || *b == 0x7f) {
            return Ok(Err(HeadFault::Malformed));
        }
        by_name.entry(name).or_default().push(value);
    }
    Ok(Ok((by_name, spaced, folded)))
}

/// Why a request's head is refused, as Go's server tells them apart in what it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeadFault {
    /// `431 Request Header Fields Too Large`.
    TooLarge,
    /// `400 Bad Request` and no more.
    Malformed,
    /// A status and a text Go names in the status line and in the body.
    Named(u16, &'static str),
    /// `501 Not Implemented`: a transfer encoding other than chunked.
    Encoding,
}

impl HeadFault {
    /// What Go's server writes before it closes the connection.
    fn answer(self) -> String {
        match self {
            HeadFault::TooLarge => {
                format!(
                    "HTTP/1.1 431 Request Header Fields Too Large{ERROR_HEADERS}431 Request Header Fields Too Large"
                )
            }
            HeadFault::Malformed => format!("HTTP/1.1 400 Bad Request{ERROR_HEADERS}400 Bad Request"),
            HeadFault::Named(code, text) => {
                let status = status_text(code);
                format!("HTTP/1.1 {code} {status}: {text}{ERROR_HEADERS}{code} {status}: {text}")
            }
            HeadFault::Encoding => {
                format!("HTTP/1.1 501 Not Implemented{ERROR_HEADERS}Unsupported transfer encoding")
            }
        }
    }
}

/// Takes `%XX` escapes out of a path. Go's `url.PathUnescape`, which leaves a plus sign as it is.
fn path_unescape(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut at = 0;
    while at < s.len() {
        if s[at] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            out.push((hex(*s.get(at + 1)?)? * 16 + hex(*s.get(at + 2)?)?) as u8);
            at += 3;
        } else {
            out.push(s[at]);
            at += 1;
        }
    }
    Some(out)
}

/// A request's head, read and checked.
#[derive(Debug)]
struct Head {
    method: String,
    path: String,
    query: String,
    /// Whether the request is HTTP/1.1 or later; otherwise it is HTTP/1.0.
    one_one: bool,
    /// The line HTTP/2 begins with, and no header: Go gives it to the handler and ends the connection after.
    preface: bool,
    headers: Headers,
    folded: bool,
    framing: Framing,
}

impl Head {
    fn first(&self, name: &str) -> Option<&[u8]> {
        self.headers.get(name).and_then(|v| v.first()).map(Vec::as_slice)
    }

    /// Whether a header that lists words holds this one, in any case. Go's `httpguts.HeaderValuesContainsToken`.
    fn lists(&self, name: &str, word: &str) -> bool {
        self.headers.get(name).is_some_and(|values| {
            values
                .iter()
                .flat_map(|v| v.split(|b| *b == b','))
                .any(|part| part.trim_ascii().eq_ignore_ascii_case(word.as_bytes()))
        })
    }
}

fn read_head(wire: &mut Wire<'_>) -> io::Result<Result<Head, HeadFault>> {
    let mut budget = MAX_HEAD;
    let Some(line) = wire.line(&mut budget)? else {
        return Ok(Err(HeadFault::TooLarge));
    };
    // The method to the first space, the target to the next, and the version is the rest.
    let mut parts = line.splitn(3, |b| *b == b' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(Err(HeadFault::Malformed));
    };
    if !token(method) {
        return Ok(Err(HeadFault::Malformed));
    }
    // Go reads the whole head before it says which versions it serves: every 1.x, and the line that HTTP/2
    // begins with, which it leaves to the handler.
    let preface = version == b"HTTP/2.0" && method == b"PRI" && target == b"*";
    let (one_one, served) = match version {
        b"HTTP/1.1" => (true, true),
        b"HTTP/1.0" => (false, true),
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor] if major.is_ascii_digit() && minor.is_ascii_digit() => {
            let at_least = *major > b'1' || (*major == b'1' && *minor >= b'1');
            (at_least, *major == b'1' || preface)
        }
        _ => return Ok(Err(HeadFault::Malformed)),
    };
    // The target: a path, or a whole URL of which the path is taken, or the star.
    let origin = match target {
        [b'/', ..] | b"*" => target,
        // CONNECT names a host and a port and no path: the handler is asked for the empty path, as Go's is.
        _ if method == b"CONNECT" => {
            if !authority(target) {
                return Ok(Err(HeadFault::Malformed));
            }
            &target[target.len()..]
        }
        _ => {
            let after = [&b"http://"[..], &b"https://"[..]]
                .iter()
                .find_map(|scheme| target.strip_prefix(*scheme));
            match after {
                Some(rest) => rest.iter().position(|b| *b == b'/').map_or(&b"/"[..], |at| &rest[at..]),
                None => return Ok(Err(HeadFault::Malformed)),
            }
        }
    };
    if origin.iter().any(|b| *b <= b' ' || *b == 0x7f) {
        return Ok(Err(HeadFault::Malformed));
    }
    let (raw_path, query) = match origin.iter().position(|b| *b == b'?') {
        Some(at) => (&origin[..at], &origin[at + 1..]),
        None => (origin, &origin[origin.len()..]),
    };
    let Some(path) = path_unescape(raw_path) else {
        return Ok(Err(HeadFault::Malformed));
    };
    let (headers, spaced, folded) = match read_headers(wire, &mut budget)? {
        Ok(read) => read,
        Err(fault) => return Ok(Err(fault)),
    };
    let hosts = headers.get("host").map_or(0, Vec::len);
    if hosts > 1 {
        // Go's reader of a request refuses this itself, so the answer has no words of its own.
        return Ok(Err(HeadFault::Malformed));
    }
    let preface = preface && headers.is_empty();
    let framing = match (headers.get("transfer-encoding"), headers.get("content-length")) {
        (Some(encodings), _) => {
            if !(one_one && encodings.len() == 1 && encodings[0].eq_ignore_ascii_case(b"chunked")) {
                return Ok(Err(HeadFault::Encoding));
            }
            Framing::Chunked(false)
        }
        (None, None) => Framing::Length(0),
        (None, Some(lengths)) => {
            let first = lengths[0].as_slice();
            let same = lengths.iter().all(|l| l == first);
            let digits = !first.is_empty() && first.iter().all(u8::is_ascii_digit);
            match std::str::from_utf8(first).ok().and_then(|l| l.parse::<usize>().ok()) {
                Some(n) if same && digits => Framing::Length(n),
                _ => return Ok(Err(HeadFault::Malformed)),
            }
        }
    };
    if !served {
        return Ok(Err(HeadFault::Named(505, "unsupported protocol version")));
    }
    if one_one && hosts == 0 && !preface && method != b"CONNECT" {
        return Ok(Err(HeadFault::Named(400, "missing required Host header")));
    }
    if headers.get("host").is_some_and(|h| !valid_host(&h[0])) {
        return Ok(Err(HeadFault::Named(400, "malformed Host header")));
    }
    if spaced {
        return Ok(Err(HeadFault::Named(400, "invalid header name")));
    }
    Ok(Ok(Head {
        method: String::from_utf8_lossy(method).into_owned(),
        path: String::from_utf8_lossy(&path).into_owned(),
        query: String::from_utf8_lossy(query).into_owned(),
        one_one,
        preface,
        headers,
        folded,
        framing,
    }))
}

/// Whether a CONNECT's target is a host with or without a port, as far as Go's parser of a URL is asked here:
/// the bytes a host may hold, and nothing but digits after the last colon outside brackets.
fn authority(target: &[u8]) -> bool {
    let named = |b: &u8| b.is_ascii_alphanumeric() || b"-._~%[]:".contains(b);
    if target.is_empty() || !target.iter().all(named) {
        return false;
    }
    let after = target.iter().rposition(|b| *b == b']').map_or(0, |at| at + 1);
    match target[after..].iter().rposition(|b| *b == b':') {
        Some(at) => target[after + at + 1..].iter().all(u8::is_ascii_digit),
        None => true,
    }
}

/// A request on a connection, as its handler reads it.
struct Incoming<'w, 'a> {
    head: Head,
    wire: &'w mut Wire<'a>,
    ctx: Context,
    write_by: Instant,
    /// Whether `100 Continue` is still owed before the body is read.
    expects: bool,
    /// The body was longer than the handler allowed, or could not be read: the connection ends with the reply.
    spoiled: bool,
    /// The body was longer than the handler allowed: Go then names the connection's end among the headers.
    over: bool,
    /// Ends `ctx`, for the watch on the connection.
    cancel: Cancel,
    watch: Option<&'w Watch>,
    sock: &'w Arc<Sock>,
    /// The watch on the connection, once it is kept.
    watched: Option<Watched<'w>>,
}

impl Incoming<'_, '_> {
    /// Has the request's context end when its caller goes, from the moment the whole request has been read and
    /// nothing follows it. Go's server begins its read in the background at the same moment; like it, a caller
    /// that has sent its next request already is not seen to go.
    fn watch_if_read(&mut self) {
        let read = matches!(self.head.framing, Framing::Length(0) | Framing::Chunked(true));
        if let Some(watch) = self
            .watch
            .filter(|_| read && self.watched.is_none() && self.wire.buf.is_empty())
        {
            self.watched = Some(watch.on(self.sock, &self.cancel));
        }
    }
}

impl Request for Incoming<'_, '_> {
    fn method(&self) -> &str {
        &self.head.method
    }
    fn path(&self) -> &str {
        &self.head.path
    }
    fn raw_query(&self) -> &str {
        &self.head.query
    }
    fn header(&self, name: &str) -> Option<&[u8]> {
        self.head.first(&name.to_ascii_lowercase())
    }
    fn unique_header(&self, name: &str) -> Option<&[u8]> {
        // Refuse all security-sensitive unique lookups when any field was
        // unfolded; the normalized representation cannot preserve its syntax.
        if self.head.folded {
            return None;
        }
        let values = self.head.headers.get(&name.to_ascii_lowercase())?;
        match values.as_slice() {
            [value] => Some(value.as_slice()),
            _ => None,
        }
    }
    fn at_least_1_1(&self) -> bool {
        self.head.one_one
    }
    fn context(&self) -> Context {
        self.ctx.clone()
    }
    fn body(&mut self, limit: usize) -> Result<Vec<u8>, BodyError> {
        if self.expects {
            self.expects = false;
            if self
                .wire
                .sock
                .write_all_by(b"HTTP/1.1 100 Continue\r\n\r\n", self.write_by)
                .is_err()
            {
                self.spoiled = true;
                return Err(BodyError::Failed);
            }
        }
        match read_body(self.wire, &mut self.head.framing, limit) {
            Ok(b) if b.len() > limit => {
                self.spoiled = true;
                self.over = true;
                Err(BodyError::TooLarge)
            }
            Ok(b) => {
                self.watch_if_read();
                Ok(b)
            }
            Err(_) => {
                self.spoiled = true;
                Err(BodyError::Failed)
            }
        }
    }
}

/// Whether a status has no body. Go's `bodyAllowedForStatus`, turned round.
fn bodiless(status: u16) -> bool {
    status == 204 || status == 304 || status < 200
}

/// Whether a body left Go's writer before its handler returned. The writer holds `BUFFERED` bytes; a handler that
/// writes more at once, having named no length, has the head written then, when the length is not yet known.
fn early(w: &Response) -> bool {
    !bodiless(w.status) && w.get("Content-Length").is_none() && w.body.len() > BUFFERED
}

/// A response as Go's server writes it: the handler's headers in the order of their names, then the date, the
/// length, a type where the handler set none, the connection's fate, and the body's encoding. A body that left
/// the writer early (`early`) has no length: it goes in one chunk, or to a caller of HTTP/1.0 as it is, with
/// the connection's end after it. A HEAD is answered with the length of a body the handler wrote, and no body.
fn encode_response(w: &Response, method: &str, one_one: bool, close: bool, keep_alive_asked: bool) -> Vec<u8> {
    let bodiless = bodiless(w.status);
    let head_only = method == "HEAD";
    let early = early(w);
    let chunked = early && one_one && !head_only;
    let mut out = format!(
        "HTTP/1.{} {} {}\r\n",
        u8::from(one_one),
        w.status,
        status_text(w.status)
    );
    let mut own: Vec<&(String, String)> = w.headers.iter().collect();
    own.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, value) in own {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if w.get("Date").is_none() {
        out.push_str(&format!("Date: {}\r\n", http_date(SystemTime::now())));
    }
    let length_known = !bodiless && !early && w.get("Content-Length").is_none();
    if length_known && (!head_only || !w.body.is_empty()) {
        out.push_str(&format!("Content-Length: {}\r\n", w.body.len()));
    }
    if !bodiless && !w.body.is_empty() && w.get("Content-Type").is_none() {
        // Go looks at the body to name its type. These handlers name their own wherever they write one.
        out.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    }
    // A handler that named the connection's fate has it among its own headers above, and it is not said twice.
    let said = w.get("Connection").is_some();
    if close && one_one && !said {
        out.push_str("Connection: close\r\n");
    } else if !close && !one_one && keep_alive_asked && !said {
        out.push_str("Connection: keep-alive\r\n");
    }
    if chunked {
        out.push_str("Transfer-Encoding: chunked\r\n");
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    if chunked {
        out.extend_from_slice(format!("{:x}\r\n", w.body.len()).as_bytes());
        out.extend_from_slice(&w.body);
        out.extend_from_slice(b"\r\n0\r\n\r\n");
    } else if !bodiless && !head_only {
        out.extend_from_slice(&w.body);
    }
    out
}

/// The connections whose callers are watched while their handlers run, and the thread that watches them. Go's
/// server reads in the background on each connection; here one thread waits on all of them.
struct Watch {
    shared: Arc<Mutex<Watching>>,
    /// Written to when a connection is added; its closing ends the thread. `None` until the first watch, and
    /// for as long as the system gives no pair of sockets.
    tell: Mutex<Option<UnixStream>>,
    /// The requests that were not watched because the pair or the thread could not be had.
    unwatched: Arc<AtomicU64>,
    /// Has the pair and the thread fail, as a system out of descriptors or threads does.
    #[cfg(test)]
    failing: std::sync::atomic::AtomicBool,
    /// Has the thread alone fail, when the pair is there already.
    #[cfg(test)]
    failing_thread: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct Watching {
    conns: BTreeMap<u64, (Arc<Sock>, Cancel)>,
    next: u64,
    /// Whether the thread runs, which it does from the first watch for which it could be started.
    started: bool,
    /// The thread's end of the pair, once there is a pair.
    hear: Option<Arc<UnixStream>>,
    /// Has the thread leave when it is next told, as it does when the system refuses its wait.
    #[cfg(test)]
    leave: bool,
}

/// A connection under watch; dropping it ends the watch.
struct Watched<'a> {
    of: &'a Watch,
    id: u64,
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        self.of.shared.lock().unwrap().conns.remove(&self.id);
    }
}

impl Watch {
    fn new() -> Watch {
        Watch {
            shared: Arc::new(Mutex::new(Watching::default())),
            tell: Mutex::new(None),
            unwatched: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            failing: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            failing_thread: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The pair of sockets the thread is told by.
    fn pair(&self) -> io::Result<(UnixStream, UnixStream)> {
        #[cfg(test)]
        if self.failing.load(Ordering::SeqCst) {
            return Err(io::Error::other("a test has the watch fail"));
        }
        let (tell, hear) = UnixStream::pair()?;
        tell.set_nonblocking(true)?;
        hear.set_nonblocking(true)?;
        Ok((tell, hear))
    }

    fn spawn(&self, hear: Arc<UnixStream>) -> io::Result<()> {
        #[cfg(test)]
        if self.failing.load(Ordering::SeqCst) || self.failing_thread.load(Ordering::SeqCst) {
            return Err(io::Error::other("a test has the watch fail"));
        }
        let shared = self.shared.clone();
        let unwatched = self.unwatched.clone();
        std::thread::Builder::new()
            .spawn(move || {
                Watch::run(&shared, &hear);
                // The thread leaves when the server is gone, and when the system refuses its wait or its end
                // of the pair. What it leaves in the list is watched by nobody and is counted. The next watch
                // finds no thread and no pair, and asks the system for both again.
                let mut watching = shared.lock().unwrap();
                watching.started = false;
                watching.hear = None;
                let left = std::mem::take(&mut watching.conns).len() as u64;
                unwatched.fetch_add(left, Ordering::SeqCst);
            })
            .map(|_| ())
    }

    /// Watches `sock` until what is returned is dropped: `cancel` is told when its other side ends the
    /// connection. The pair of sockets and the thread are made with the first watch. If the system gives
    /// either of them not, this request is not watched and lasts to its own end, it is counted, and the next
    /// watch asks the system again.
    fn on(&self, sock: &Arc<Sock>, cancel: &Cancel) -> Watched<'_> {
        // Over TLS the read that took the request may have taken more into the session: the caller's next
        // request, or its closing of the session. Nothing arrives on the connection for either any more, so
        // the session is asked here, where the connection passes from its handler to the watch. Bytes come
        // before a closing, as in a read: a caller whose next request is there is not seen to go.
        match sock.held() {
            Some(Pending::End) => {
                cancel.cancel();
                return Watched { of: self, id: 0 };
            }
            Some(_) => return Watched { of: self, id: 0 },
            None => {}
        }
        let mut tell = self.tell.lock().unwrap();
        let mut watching = self.shared.lock().unwrap();
        watching.next += 1;
        let id = watching.next;
        // No pair yet, or the thread that held the other end of it has left.
        if tell.is_none() || watching.hear.is_none() {
            if let Ok((ours, theirs)) = self.pair() {
                *tell = Some(ours);
                watching.hear = Some(Arc::new(theirs));
            }
        }
        if !watching.started {
            if let Some(hear) = watching.hear.clone() {
                watching.started = self.spawn(hear).is_ok();
            }
        }
        if !watching.started {
            self.unwatched.fetch_add(1, Ordering::SeqCst);
            return Watched { of: self, id };
        }
        watching.conns.insert(id, (sock.clone(), cancel.clone()));
        drop(watching);
        if let Some(mut to) = tell.as_ref() {
            // A full pipe has told the thread already.
            let _ = to.write_all(&[0]);
        }
        drop(tell);
        // The session is asked once more, now that the watch is in the list. A look that the thread began for
        // the request before this one may have given the session the caller's closing after the question
        // above was answered, and that will not arrive on the connection again. If the look has ended, the
        // session says so here. If it has not, it ends after this watch was listed, and the thread gives what
        // it found to the watch the connection has then, which is this one.
        if let Some(known) = sock.held() {
            self.shared.lock().unwrap().conns.remove(&id);
            if matches!(known, Pending::End) {
                cancel.cancel();
            }
        }
        Watched { of: self, id }
    }

    fn run(shared: &Mutex<Watching>, mut hear: &UnixStream) {
        loop {
            // The connections are held for as long as their descriptors are waited on.
            let set: Vec<(u64, Arc<Sock>)> = {
                let watching = shared.lock().unwrap();
                watching.conns.iter().map(|(id, c)| (*id, c.0.clone())).collect()
            };
            let fds: Vec<_> = set.iter().map(|(_, sock)| sock.descriptor()).collect();
            let Ok((ready, told)) = wait_for_any(&fds, hear.as_raw_fd()) else {
                return;
            };
            if told {
                let mut said = [0u8; 256];
                match hear.read(&mut said) {
                    // The server is gone.
                    Ok(0) => return,
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
            #[cfg(test)]
            if std::mem::take(&mut shared.lock().unwrap().leave) {
                return;
            }
            // Each connection that has something is looked at once, and not under the lock of the list: over
            // TLS the look reads the connection and works the session, and a watch that begins or ends meanwhile
            // does not wait for that. A connection whose watch has ended in between loses nothing by the look:
            // what was read stays with its session.
            let seen: Vec<(u64, &Arc<Sock>, Pending)> = set
                .iter()
                .zip(&ready)
                .filter(|(_, ready)| **ready)
                .map(|((id, sock), _)| (*id, sock, sock.pending()))
                .collect();
            let mut gone = Vec::new();
            {
                let mut watching = shared.lock().unwrap();
                for (id, sock, what) in seen {
                    match what {
                        Pending::Nothing => {}
                        // The caller's next request: it is there and no more is asked, as in Go. A watch that
                        // has ended in between is no longer in the list, and bytes are not its successor's
                        // to hear of: they may be the very request that successor serves.
                        Pending::Bytes => {
                            watching.conns.remove(&id);
                        }
                        // The end of a connection is the end for whatever request it serves. When the watch
                        // that was looked at has ended in between and the connection has another by now, the
                        // end is that one's: over TLS the look took the closing from the connection, and it
                        // will not arrive there again.
                        Pending::End => {
                            let now = if watching.conns.contains_key(&id) {
                                Some(id)
                            } else {
                                watching
                                    .conns
                                    .iter()
                                    .find(|(_, held)| Arc::ptr_eq(&held.0, sock))
                                    .map(|(id, _)| *id)
                            };
                            gone.extend(now.and_then(|id| watching.conns.remove(&id)));
                        }
                    }
                }
            }
            // The requests are ended without the lock of the list: ending one wakes its sleepers under the
            // node's lock, and a watch that begins or ends meanwhile does not wait for that.
            for (_, cancel) in gone {
                cancel.cancel();
            }
        }
    }
}

struct State {
    closed: bool,
    /// The other ends of the pairs the listeners wait on beside their sockets.
    listeners: Vec<UnixStream>,
    /// The connections, each with whether it is between requests.
    conns: BTreeMap<u64, (Arc<Sock>, bool)>,
    next: u64,
}

/// Go's `http.Server`, for one handler.
pub struct HttpServer {
    handler: Arc<dyn Handler>,
    times: Times,
    /// What every request's context is made of. Go's `BaseContext`.
    base: Context,
    /// When set, every connection is a TLS session. Go's `ServeTLS`.
    tls: Option<Tls>,
    /// The most connections at one time.
    most: usize,
    state: Mutex<State>,
    /// Told when a connection ends or the server is shut down, for a listener that waits for room.
    room: Condvar,
    watch: Watch,
}

/// Why `serve` returned.
#[derive(Debug)]
pub enum Served {
    /// The server was shut down. Go's `http.ErrServerClosed`.
    Closed,
    Io(io::Error),
}

impl HttpServer {
    pub fn new(handler: Arc<dyn Handler>, times: Times, base: Context) -> Arc<HttpServer> {
        Self::with(handler, times, base, None, MAX_CONNECTIONS)
    }

    /// A server whose every connection is a TLS session with this certificate. Go's `ServeTLS` with the
    /// server's `TLSConfig`.
    pub fn new_tls(handler: Arc<dyn Handler>, times: Times, base: Context, tls: &Tls) -> Arc<HttpServer> {
        Self::with(handler, times, base, Some(tls.for_http()), MAX_CONNECTIONS)
    }

    /// A server of at most `most` connections at one time. A listener of a full server leaves the next
    /// connection with the system until one ends; one handed to [`HttpServer::accept`] is closed.
    pub fn with_room(handler: Arc<dyn Handler>, times: Times, base: Context, most: usize) -> Arc<HttpServer> {
        Self::with(handler, times, base, None, most)
    }

    fn with(handler: Arc<dyn Handler>, times: Times, base: Context, tls: Option<Tls>, most: usize) -> Arc<HttpServer> {
        Arc::new(HttpServer {
            handler,
            times,
            base,
            tls,
            most: most.max(1),
            state: Mutex::new(State {
                closed: false,
                listeners: Vec::new(),
                conns: BTreeMap::new(),
                next: 0,
            }),
            room: Condvar::new(),
            watch: Watch::new(),
        })
    }

    /// The requests whose callers were not watched because the system gave no pair of sockets or no thread for
    /// it. Such a request lasts to its own end; the next one asks the system again.
    pub fn unwatched(&self) -> u64 {
        self.watch.unwatched.load(Ordering::SeqCst)
    }

    /// The connections being served.
    /// The connections under watch.
    #[cfg(test)]
    fn watched(&self) -> usize {
        self.watch.shared.lock().unwrap().conns.len()
    }

    pub fn connections(&self) -> usize {
        self.state.lock().unwrap().conns.len()
    }

    fn ended(&self, id: u64) {
        self.state.lock().unwrap().conns.remove(&id);
        self.room.notify_all();
    }

    /// Accepts connections until the server is shut down or the listener fails. Go's `Serve`.
    pub fn serve(self: &Arc<HttpServer>, ln: Listener) -> Served {
        if let Err(e) = ln.prepare() {
            return Served::Io(e);
        }
        let (stop, stopper) = match UnixStream::pair() {
            Ok(pair) => pair,
            Err(e) => return Served::Io(e),
        };
        {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Served::Closed;
            }
            state.listeners.push(stopper);
        }
        loop {
            {
                let mut state = self.state.lock().unwrap();
                while !state.closed && state.conns.len() >= self.most {
                    state = self.room.wait(state).unwrap();
                }
                if state.closed {
                    return Served::Closed;
                }
            }
            match ln.accept_or(&stop) {
                Ok(Accepted::Stopped) => return Served::Closed,
                Ok(Accepted::Sock(raw)) => self.accept(raw),
                Err(e) => {
                    if self.state.lock().unwrap().closed {
                        return Served::Closed;
                    }
                    // Too many open files here or in the system, or a connection that went before it was
                    // taken: Go's server waits and accepts again.
                    let passing =
                        matches!(e.raw_os_error(), Some(23 | 24)) || e.kind() == io::ErrorKind::ConnectionAborted;
                    if !passing {
                        return Served::Io(e);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    /// Serves one connection on a thread of its own.
    pub fn accept(self: &Arc<HttpServer>, raw: Sock) {
        let raw = match &self.tls {
            Some(tls) => match tls.over(raw) {
                Ok(secure) => secure,
                Err(_) => return,
            },
            None => raw,
        };
        let sock = Arc::new(raw);
        let id = {
            let mut state = self.state.lock().unwrap();
            if state.closed || state.conns.len() >= self.most {
                sock.cut();
                return;
            }
            state.next += 1;
            let id = state.next;
            state.conns.insert(id, (sock.clone(), true));
            id
        };
        let srv = self.clone();
        let running = sock.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            srv.run(id, &running);
            let _ = running.shutdown(Shutdown::Both);
            srv.ended(id);
        });
        if spawned.is_err() {
            // No thread to serve it: the connection is closed, as one over a limit is.
            sock.cut();
            self.ended(id);
        }
    }

    /// Marks a connection as between requests or not. `false` when the server has been shut down, which ends
    /// a connection that is between requests.
    fn mark(&self, id: u64, idle: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(conn) = state.conns.get_mut(&id) {
            conn.1 = idle;
        }
        !state.closed
    }

    fn run(&self, id: u64, sock: &Arc<Sock>) {
        let accepted = Instant::now();
        let mut wire = Wire {
            sock: sock.as_ref(),
            buf: Vec::new(),
            by: accepted + self.times.read_header,
            ctx: None,
        };
        let mut first = true;
        loop {
            // Between requests: the first byte of the next one is waited for. A new connection has the time of
            // a head for its whole first head; a kept one may be idle for longer.
            if !self.mark(id, true) {
                return;
            }
            if wire.buf.is_empty() {
                wire.by = if first {
                    accepted + self.times.read_header
                } else {
                    Instant::now() + self.times.idle
                };
                if !matches!(wire.more(), Ok(n) if n > 0) {
                    return;
                }
            }
            if !self.mark(id, false) {
                return;
            }
            let began = if first { accepted } else { Instant::now() };
            first = false;
            wire.by = began + self.times.read_header;
            let head = match read_head(&mut wire) {
                Err(_) => return,
                Ok(Err(fault)) => {
                    let _ = sock.write_all_by(fault.answer().as_bytes(), Instant::now() + self.times.write);
                    return;
                }
                Ok(Ok(head)) => head,
            };
            wire.by = began + self.times.read;
            let (method, one_one) = (head.method.clone(), head.one_one);
            let asked_close = head.lists("connection", "close") || head.preface;
            let asked_keep = head.lists("connection", "keep-alive");
            let expects = one_one && head.lists("expect", "100-continue") && head.framing != Framing::Length(0);
            let write_by = Instant::now() + self.times.write;
            // An expectation Go's server does not know it refuses itself, and ends the connection.
            if !head.lists("expect", "100-continue") && head.first("expect").is_some_and(|v| !v.is_empty()) {
                let mut w = Response::new(417);
                w.set("Connection", "close");
                let _ = sock.write_all_by(&encode_response(&w, &method, one_one, true, false), write_by);
                return;
            }
            // The request's context ends with the server's, and when the caller ends the connection.
            let (ctx, cancel) = self.base.child();
            let mut request = Incoming {
                head,
                wire: &mut wire,
                ctx,
                write_by,
                expects,
                spoiled: false,
                over: false,
                cancel,
                watch: Some(&self.watch),
                sock,
                watched: None,
            };
            request.watch_if_read();
            let mut response = if request.head.method == "OPTIONS" && request.head.path == "*" {
                // Go's server answers this itself: nothing, once it has read up to 4 KiB of a body.
                let mut w = Response::new(200);
                w.set("Content-Length", "0");
                let _ = request.body(4 << 10);
                w
            } else {
                self.handler.serve(&mut request)
            };
            // The request ends here, whole: its watch ends, and the connection's bytes are free again. A request
            // that is taken apart is still held to its end by the compiler, for the watch's sake.
            let (spoiled, owed, mut left) = (request.spoiled, request.expects, request.head.framing);
            if request.over && response.get("Connection").is_none() {
                response.set("Connection", "close");
            }
            drop(request);
            // What the handler left of the body is read, if it is little; otherwise the connection ends.
            let mut close = spoiled || owed || asked_close || !(one_one || asked_keep);
            // A handler that says the connection ends has it ended, as Go's writer of the head does.
            close |= response
                .get("Connection")
                .is_some_and(|said| said.split(',').any(|word| word.trim().eq_ignore_ascii_case("close")));
            if !close {
                match read_body(&mut wire, &mut left, MAX_DRAIN) {
                    Ok(rest) if rest.len() <= MAX_DRAIN => {}
                    _ => close = true,
                }
            }
            // A caller of HTTP/1.0 is told where a body without a length ends by the connection's end.
            close |= !one_one && method != "HEAD" && early(&response);
            close |= self.state.lock().unwrap().closed;
            let bytes = encode_response(&response, &method, one_one, close, asked_keep);
            if sock.write_all_by(&bytes, write_by).is_err() || close {
                return;
            }
        }
    }

    /// Stops accepting, ends the connections that are between requests, and waits up to `grace` for the others
    /// to end. `true` when all have. Go's `Shutdown` with a context of that length.
    pub fn shutdown(&self, grace: Duration) -> bool {
        let by = Instant::now() + grace;
        {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.listeners.clear();
        }
        self.room.notify_all();
        loop {
            {
                let state = self.state.lock().unwrap();
                for (sock, idle) in state.conns.values() {
                    if *idle {
                        sock.cut();
                    }
                }
                if state.conns.is_empty() {
                    return true;
                }
            }
            if Instant::now() >= by {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// What a context's end is to a call on a socket: the error with the context's own words.
fn ended(ctx: &Context) -> io::Result<()> {
    ctx.err().map_err(|e| io::Error::other(e.message().to_string()))
}

/// Writes all of `buf` by `by`, or until `ctx` ends: a write that waits for room looks at the context every
/// [`LOOK`], as a read does, so that a peer which reads nothing does not hold a call that was given up.
fn write_under(sock: &Sock, ctx: &Context, mut buf: &[u8], by: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        ended(ctx)?;
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(late());
        }
        match sock.write_within(buf, left.min(LOOK)) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => buf = &buf[n..],
            Err(e) if timed_out(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Has `work` done on a thread of its own and waits for what it gives, no longer than to `by` and no longer
/// than `ctx` lasts, looking at the context every [`LOOK`]. Work that is left behind ends by itself, and what
/// it gives then is dropped: a connection made too late is closed by that.
///
/// It is how a call that the system cannot be asked to give up, the finding of an address and a connect, is
/// given up all the same. Go's dialer does both under the request's context.
fn under<T: Send + 'static>(
    ctx: &Context,
    by: Instant,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    ended(ctx)?;
    let (gives, given) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("dial".into()).spawn(move || {
        // Nobody waits any more when this fails, and what was made is dropped with it.
        let _ = gives.send(work());
    })?;
    loop {
        ended(ctx)?;
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(late());
        }
        match given.recv_timeout(left.min(LOOK)) {
            Ok(gave) => return gave,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // The thread ended without an answer: the work panicked.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("the dial ended without an answer"));
            }
        }
    }
}

/// Makes one POST on a connection and reads the answer. The connection is used for nothing else.
pub fn exchange(
    sock: &Sock,
    ctx: &Context,
    host: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    limit: usize,
) -> io::Result<Answered> {
    // A context with no deadline is given a day, which no call of a peer lasts.
    let by = ctx
        .deadline()
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400));
    // Go's transport sends no value that could end its line: no control byte but a tab. What names the request
    // is held to the same, since it is written into the same head.
    let ends_no_line = |text: &str| text.bytes().all(|b| b == b'\t' || (b >= b' ' && b != 0x7f));
    if !ends_no_line(host) || !ends_no_line(target) || target.contains(' ') {
        return Err(bad("net/http: invalid request"));
    }
    // A port that is empty is not sent, as Go sends none.
    let named = host.strip_suffix(':').unwrap_or(host);
    let mut head = format!(
        "POST {target} HTTP/1.1\r\nHost: {named}\r\nUser-Agent: Go-http-client/1.1\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        if !ends_no_line(value) {
            return Err(bad(&format!("net/http: invalid header field value for {name:?}")));
        }
        if !token(name.as_bytes()) {
            return Err(bad(&format!("net/http: invalid header field name {name:?}")));
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    write_under(sock, ctx, &bytes, by)?;

    let mut wire = Wire {
        sock,
        buf: Vec::new(),
        by,
        ctx: Some(ctx),
    };
    loop {
        let mut budget = MAX_HEAD;
        let line = wire.line(&mut budget)?.ok_or_else(|| bad("response header too long"))?;
        let mut parts = line.splitn(3, |b| *b == b' ');
        let status = match (parts.next(), parts.next()) {
            (Some(version), Some(code)) if version.starts_with(b"HTTP/1.") && code.len() == 3 => {
                std::str::from_utf8(code).ok().and_then(|c| c.parse::<u16>().ok())
            }
            _ => None,
        };
        let status = status.ok_or_else(|| bad("malformed HTTP response"))?;
        let headers = match read_headers(&mut wire, &mut budget)? {
            // Go's client takes a name with a space in it as it comes.
            Ok((headers, _, _)) => headers,
            Err(_) => return Err(bad("malformed HTTP response header")),
        };
        if status < 200 {
            // `100 Continue` and its kind come before the answer.
            continue;
        }
        let chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.iter().any(|e| e.eq_ignore_ascii_case(b"chunked")));
        let length = headers
            .get("content-length")
            .and_then(|v| std::str::from_utf8(&v[0]).ok())
            .and_then(|l| l.parse::<usize>().ok());
        if status != 200 {
            // The status is the answer: its body is not waited for, so that one that is late or broken cannot
            // hide the status. Go's mesh looks at the status before it reads.
            return Ok(Answered {
                status,
                body: Vec::new(),
            });
        }
        let mut framing = match (chunked, length) {
            (true, _) => Framing::Chunked(false),
            (false, Some(n)) => Framing::Length(n),
            (false, None) => Framing::ToEnd,
        };
        let body = read_body(&mut wire, &mut framing, limit)?;
        return Ok(Answered { status, body });
    }
}

/// The host and the path of an `http` URL, as a request is sent to them.
fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, "/"),
    };
    (!host.is_empty()).then_some((host, path))
}

/// How the host of a URL is used: Go keeps the three apart, and so does this.
#[derive(Debug, PartialEq, Eq)]
struct Called {
    /// The name or the address that is looked up and dialed, with its escapes undone: an address of IPv6
    /// without its brackets and with its zone.
    name: String,
    /// 80 when the URL names none or an empty one.
    port: u16,
    /// What `Host` says: an address of IPv6 in brackets and without its zone, as Go's `removeZone` leaves it,
    /// and the port only if the URL names one.
    host: String,
}

/// The forms of the host of a URL, which is given as a mesh keeps it (`peers`): escaped. A host with a byte that
/// is not ASCII is not called: Go writes such a name by the rules of IDNA, which are not ported.
fn called(host: &str) -> Result<Called, String> {
    let (inner, after, bracketed) = match host.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((inner, after)) => (inner, after, true),
        None => match host.rsplit_once(':') {
            Some((name, _)) => (name, &host[name.len()..], false),
            None => (host, "", false),
        },
    };
    let port = match after.strip_prefix(':') {
        None if after.is_empty() => 80,
        Some("") => 80,
        Some(digits) => digits.parse::<u16>().map_err(|_| format!("invalid port {digits:?}"))?,
        None => return Err(format!("invalid host {host:?}")),
    };
    let mut name = Vec::with_capacity(inner.len());
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u8::from_str_radix(d, 16).ok());
        name.push(escaped.unwrap_or(bytes[i]));
        i += if escaped.is_some() { 3 } else { 1 };
    }
    if name.is_empty() {
        return Err(format!("invalid host {host:?}"));
    }
    if !name.is_ascii() {
        return Err("a host that is not ASCII is not called here: Go names it by IDNA, which is not ported".into());
    }
    let name = String::from_utf8(name).map_err(|_| format!("invalid host {host:?}"))?;
    let shown = if after.len() > 1 { after } else { "" };
    let host = if bracketed {
        let address = name.split('%').next().unwrap_or_default();
        format!("[{address}]{shown}")
    } else {
        format!("{name}{shown}")
    };
    Ok(Called { name, port, host })
}

/// The client the mesh of peers calls through: one connection for each POST, over TCP, without TLS. Go's
/// `http.Client` keeps connections; this one does not.
#[derive(Debug, Clone, Copy, Default)]
pub struct HttpClient {
    /// The longest a whole call may take, if any. Go's `Client.Timeout`.
    pub timeout: Option<Duration>,
}

impl HttpClient {
    /// Finds the addresses of `name` and connects to the first that takes the connection, by `by`. Each address
    /// has its share of the time that is left, as Go's dialer gives it: the time divided by the addresses still
    /// to try, and not less than [`DIAL_SHARE`] while that much is left.
    fn connect(name: &str, port: u16, by: Instant) -> io::Result<TcpStream> {
        let addrs: Vec<_> = (name, port).to_socket_addrs()?.collect();
        let mut last = io::Error::new(io::ErrorKind::NotFound, "no such host");
        for (tried, addr) in addrs.iter().enumerate() {
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(late());
            }
            let share = (left / (addrs.len() - tried) as u32).max(DIAL_SHARE).min(left);
            match TcpStream::connect_timeout(addr, share) {
                Ok(stream) => return Ok(stream),
                Err(e) if timed_out(&e) => last = late(),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// A connection to `to`, made while `ctx` lasts and in no more than [`DIAL`]: the dial ends when the
    /// context does, whatever the system is doing for it then.
    fn dial(to: &Called, ctx: &Context) -> io::Result<TcpStream> {
        let limit = Instant::now() + DIAL;
        let by = ctx.deadline().map_or(limit, |own| own.min(limit));
        let (name, port) = (to.name.clone(), to.port);
        under(ctx, by, move || Self::connect(&name, port, by))
    }
}

impl Client for HttpClient {
    fn post(
        &self,
        ctx: &Context,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: usize,
    ) -> Result<Answered, StoreError> {
        // Go names the method and the URL before the reason: `Post "http://b/dostoevsky/v1": ...`.
        let failed = |why: String| StoreError::other(format!("Post {url:?}: {why}"));
        if url.starts_with("https://") {
            return Err(failed("TLS is not ported yet".into()));
        }
        let Some((host, target)) = split_url(url) else {
            return Err(failed("unsupported protocol scheme".into()));
        };
        ctx.err().map_err(|e| failed(e.message().to_string()))?;
        let ctx = match self.timeout {
            Some(timeout) => ctx.until(Instant::now() + timeout),
            None => ctx.clone(),
        };
        let to = called(host).map_err(|why| failed(format!("dial tcp: {why}")))?;
        // A context that ended while the dial waited is the reason, as it is for the exchange below.
        let stream = Self::dial(&to, &ctx).map_err(|e| match ctx.err() {
            Err(ended) => failed(ended.message().to_string()),
            Ok(()) => failed(format!("dial tcp {host}: {e}")),
        })?;
        let _ = stream.set_nodelay(true);
        let sock = Sock::Tcp(stream);
        let answered = exchange(&sock, &ctx, &to.host, target, headers, body, limit);
        let _ = sock.shutdown(Shutdown::Both);
        answered.map_err(|e| match ctx.err() {
            Err(ended) => failed(ended.message().to_string()),
            Ok(()) => failed(e.to_string()),
        })
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
