//! TLS for the connections the server and the gateway accept. No Go file is mirrored: Go's commands hand a
//! certificate and a key to `crypto/tls`, and `wireserver` and `net/http` then talk over a `tls.Conn`. Here the
//! `rustls` crate does what `crypto/tls` does there, with `ring` for the arithmetic.
//!
//! The sessions are TLS 1.2 and TLS 1.3, Go's `MinVersion: tls.VersionTLS12`. No client certificate is asked for,
//! as Go's commands ask for none.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection};

use crate::sock::{would_wait, Pending, Sock};

/// One DER value at the start of `b`: its tag, its content and what follows it.
fn der_value(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = b.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 3 || rest.len() < n {
            return None;
        }
        (
            rest[..n].iter().fold(0usize, |len, &byte| (len << 8) | byte as usize),
            &rest[n..],
        )
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// A DER value: the tag, the length, the content.
fn der_encode(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        0..=127 => out.push(content.len() as u8),
        128..=255 => out.extend([0x81, content.len() as u8]),
        _ => out.extend([0x82, (content.len() >> 8) as u8, content.len() as u8]),
    }
    out.extend_from_slice(content);
    out
}

/// The size in bytes of a private scalar of the named curve, for the two curves `ring` signs with.
fn scalar_size(curve_oid: &[u8]) -> Option<usize> {
    match curve_oid {
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07] => Some(32),
        [0x2b, 0x81, 0x04, 0x00, 0x22] => Some(48),
        _ => None,
    }
}

/// An elliptic-curve `ECPrivateKey` (RFC 5915) whose private scalar is written at the curve's size, when it was
/// written shorter or with leading zeros past it; `None` when it is at the size already or is not one of these.
/// Go's `x509.ParseECPrivateKey` reads such a key: OpenSSL used to drop the leading zeros of the scalar (the
/// `openssl` command of macOS still does, for about one key in 256), and the curve's size is a fixed-length
/// field in `ring`, which refuses them. `curve` is the size when the curve is named outside the key (PKCS #8).
fn ec_private_key_at_size(key: &[u8], curve: Option<usize>) -> Option<Vec<u8>> {
    let (0x30, body, []) = der_value(key)? else { return None };
    let (0x02, version, rest) = der_value(body)? else {
        return None;
    };
    let (0x04, scalar, after) = der_value(rest)? else {
        return None;
    };
    let size = curve
        .or_else(|| match der_value(after)? {
            (0xa0, named, _) => match der_value(named)? {
                (0x06, oid, _) => scalar_size(oid),
                _ => None,
            },
            _ => None,
        })
        .or_else(|| {
            // Not named: the size of the public key that follows says it (a point, `04`, x and y).
            let (0xa1, public, _) = der_value(after)? else {
                return None;
            };
            let (0x03, bits, _) = der_value(public)? else {
                return None;
            };
            match bits.len() {
                66 => Some(32),
                98 => Some(48),
                _ => None,
            }
        })?;
    // Already at the size: nothing to do. Longer with leading zeros: they go. Longer otherwise: not a scalar of this
    // curve, and left for `ring` to refuse.
    let written = scalar.len();
    let mut scalar = scalar;
    while scalar.len() > size && scalar[0] == 0 {
        scalar = &scalar[1..];
    }
    if scalar.len() > size || written == size {
        return None;
    }
    let mut at_size = vec![0; size - scalar.len()];
    at_size.extend_from_slice(scalar);
    let mut content = der_encode(0x02, version);
    content.extend(der_encode(0x04, &at_size));
    content.extend_from_slice(after);
    Some(der_encode(0x30, &content))
}

/// [`ec_private_key_at_size`] for an elliptic-curve key wrapped as PKCS #8 (RFC 5208), where the curve is named
/// in the algorithm and not in the key.
fn pkcs8_ec_key_at_size(key: &[u8]) -> Option<Vec<u8>> {
    let (0x30, body, []) = der_value(key)? else { return None };
    let (0x02, version, rest) = der_value(body)? else {
        return None;
    };
    let (0x30, algorithm, rest) = der_value(rest)? else {
        return None;
    };
    let (0x06, [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01], curve) = der_value(algorithm)? else {
        return None;
    };
    let (0x06, curve, _) = der_value(curve)? else {
        return None;
    };
    let (0x04, inner, after) = der_value(rest)? else {
        return None;
    };
    let inner = ec_private_key_at_size(inner, Some(scalar_size(curve)?))?;
    let mut content = der_encode(0x02, version);
    content.extend(der_encode(0x30, algorithm));
    content.extend(der_encode(0x04, &inner));
    content.extend_from_slice(after);
    Some(der_encode(0x30, &content))
}

/// A certificate with its key, ready to serve. Go's `tls.Config` as the commands make it.
#[derive(Clone)]
pub struct Tls(Arc<ServerConfig>);

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tls")
    }
}

/// Go's text for a file that cannot be read, `open NAME: no such file or directory`.
fn unread(name: &Path, e: &io::Error) -> String {
    let why = match e.kind() {
        io::ErrorKind::NotFound => "no such file or directory".to_string(),
        io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        _ => e.to_string(),
    };
    format!("open {}: {why}", name.display())
}

impl Tls {
    /// Reads the two files. Go's `tls.LoadX509KeyPair`.
    pub fn load(cert_file: &Path, key_file: &Path) -> Result<Tls, String> {
        let cert = std::fs::read(cert_file).map_err(|e| unread(cert_file, &e))?;
        let key = std::fs::read(key_file).map_err(|e| unread(key_file, &e))?;
        Tls::from_pem(&cert, &key)
    }

    /// The certificates of `cert`, the first of them the server's own, and the first key of `key`. Go's
    /// `tls.X509KeyPair`. The three refusals Go words are worded as Go words them.
    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Tls, String> {
        let mut chain = Vec::new();
        for one in CertificateDer::pem_slice_iter(cert) {
            chain.push(one.map_err(|e| format!("tls: failed to parse certificate PEM data: {e}"))?);
        }
        if chain.is_empty() {
            return Err("tls: failed to find any PEM data in certificate input".into());
        }
        let key = match PrivateKeyDer::from_pem_slice(key) {
            Ok(key) => key,
            Err(pem::Error::NoItemsFound) => return Err("tls: failed to find any PEM data in key input".into()),
            Err(e) => return Err(format!("tls: failed to parse key PEM data: {e}")),
        };
        // An elliptic-curve key whose scalar is not written at the curve's size is read as Go reads it.
        let at_size = match &key {
            PrivateKeyDer::Sec1(k) => {
                ec_private_key_at_size(k.secret_sec1_der(), None).map(|k| PrivateKeyDer::Sec1(k.into()))
            }
            PrivateKeyDer::Pkcs8(k) => {
                pkcs8_ec_key_at_size(k.secret_pkcs8_der()).map(|k| PrivateKeyDer::Pkcs8(k.into()))
            }
            _ => None,
        };
        let key = at_size.unwrap_or(key);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("tls: {e}"))?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|e| match e {
                rustls::Error::InconsistentKeys(_) => "tls: private key does not match public key".to_string(),
                e => format!("tls: {e}"),
            })?;
        Ok(Tls(Arc::new(config)))
    }

    /// The same certificate for HTTP: a client that names protocols is offered `http/1.1`. Go's `ServeTLS`
    /// offers `h2` before it; this server has no HTTP/2.
    pub fn for_http(&self) -> Tls {
        let mut config = (*self.0).clone();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Tls(Arc::new(config))
    }

    /// A session over an accepted connection. Nothing is read or written yet: the session is agreed by the first
    /// reads, within their deadlines, as Go's `tls.Server` leaves the handshake to the first read; the wire
    /// server has a thread agree it before its loop reads the connection (`agree`).
    pub fn over(&self, raw: Sock) -> Result<Sock, String> {
        let conn = ServerConnection::new(self.0.clone()).map_err(|e| format!("tls: {e}"))?;
        Ok(Sock::Tls(Box::new(Secure {
            raw,
            conn: Mutex::new(Session {
                conn,
                plain: Vec::new(),
                read: 0,
            }),
            reading: Mutex::new(vec![0; 16 << 10]),
            writing: Mutex::new(()),
            never_waits: AtomicBool::new(false),
            unsent: Mutex::new(Vec::new()),
            under_way: AtomicBool::new(false),
        })))
    }
}

/// A session with what it has read. `rustls` holds at most 16 KiB of bytes that were deciphered and not yet read,
/// and refuses to be given more of what arrived while it holds that much ("received plaintext buffer full"). What
/// arrives is not cut where the reader's turns are: one piece of it can end a full record and begin the next ones.
/// So what the session still holds deciphered is taken out of it before it is given more, and is kept here until
/// it is read; the session is then always empty when it is given more.
///
/// A reader that keeps up is given its bytes by the session itself, and nothing is kept here for it: a session
/// costs no buffer of its own while each request is read before the next arrives. What was kept for a reader
/// that fell behind is given back when it has been read, but for [`KEPT`] bytes.
struct Session {
    conn: ServerConnection,
    /// Deciphered, taken out of the session and not yet read: the bytes from `read` on. Older than anything the
    /// session holds.
    plain: Vec<u8>,
    read: usize,
}

/// The most a session keeps of the room its kept bytes had, once they have all been read. Requests that arrive
/// several in one piece, each of a few hundred bytes, are kept and read again and again in that room without
/// asking for memory each time; what a large record needed is given back. A thousand sessions that have nothing
/// to read hold four megabytes at the very most, and none if their readers always kept up.
const KEPT: usize = 4 << 10;

impl std::ops::Deref for Session {
    type Target = ServerConnection;
    fn deref(&self) -> &ServerConnection {
        &self.conn
    }
}

impl std::ops::DerefMut for Session {
    fn deref_mut(&mut self) -> &mut ServerConnection {
        &mut self.conn
    }
}

impl Session {
    /// Gives the session bytes that arrived on the connection, all of them. Each time it is given some, what it
    /// still holds deciphered is taken out first, so that it is empty then; what it deciphers of the last it was
    /// given stays in it for the reader. An error is the session's refusal of the bytes: it is broken, and what
    /// it has to say about that is its to send.
    fn feed(&mut self, mut arrived: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if self.conn.is_handshaking() {
            tests::agreeing_here();
        }
        while !arrived.is_empty() {
            self.take_plain()?;
            if self.conn.read_tls(&mut arrived)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "tls: the session takes no more",
                ));
            }
            self.conn.process_new_packets().map_err(broken)?;
        }
        Ok(())
    }

    /// Moves what the session holds deciphered behind what is kept for the reader. It asks for no more room than
    /// those bytes need, and for none when the session holds nothing.
    fn take_plain(&mut self) -> io::Result<()> {
        if self.read > 0 && self.read >= self.plain.len() / 2 {
            // What was read is at least as much as what is left: the room is used again from its start.
            self.plain.drain(..self.read);
            self.read = 0;
        }
        match self.conn.reader().read_to_end(&mut self.plain) {
            // The other side has closed the session: the reader finds that after the bytes.
            Ok(_) => Ok(()),
            // Nothing more now, or the end without the session's closing: the next read finds either. What was
            // taken before it is kept.
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::UnexpectedEof) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Everything kept has been read: the room is kept for the next time up to [`KEPT`] bytes, and given back
    /// beyond that.
    fn emptied(&mut self) {
        self.read = 0;
        if self.plain.capacity() > KEPT {
            self.plain = Vec::new();
        } else {
            self.plain.clear();
        }
    }

    /// The reader's bytes: what is kept first, in the order it came, and then what the session says of itself:
    /// that it has nothing now, that the other side closed it, or that the connection ended without that.
    fn read_plain(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read < self.plain.len() {
            let n = buf.len().min(self.plain.len() - self.read);
            buf[..n].copy_from_slice(&self.plain[self.read..self.read + n]);
            self.read += n;
            if self.read == self.plain.len() {
                self.emptied();
            }
            return Ok(n);
        }
        self.conn.reader().read(buf)
    }

    fn holds_plain(&self) -> bool {
        self.read < self.plain.len()
    }
}

/// How long the last message of a session, the notice that it is closed, may take to write. Go allows it five
/// seconds; here it is written while the server may be closing every connection, one after another.
const GOODBYE: Duration = Duration::from_secs(1);

/// A connection with a TLS session over it. One thread may read while another writes.
///
/// It is used in one of two ways. The HTTP server gives each connection a thread, which reads and writes with
/// a deadline and waits. The wire server's loop sets the connection never to wait ([`Secure::set_nonblocking`])
/// and then only reads and writes what can be read and written now; what the session has made for the other
/// side and the connection had no room for is kept in `unsent`, and the loop writes it when there is room.
pub struct Secure {
    raw: Sock,
    conn: Mutex<Session>,
    /// Held for the whole of a read, so that what arrives reaches the session in its order. It keeps the bytes
    /// as they came from the connection.
    reading: Mutex<Vec<u8>>,
    /// Held from the making of the session's output to the end of its writing, so that it leaves in its order.
    writing: Mutex<()>,
    /// The connection was set never to wait: the loop's.
    never_waits: AtomicBool,
    /// The loop's: what the session made for the other side that the connection has not taken yet. Held from
    /// the making of the session's output to the end of what can be written of it, so that it leaves in its
    /// order.
    unsent: Mutex<Vec<u8>>,
    /// The loop's: a reply has been begun and not all of it has left. Go's `Write` that has not returned.
    under_way: AtomicBool,
}

impl fmt::Debug for Secure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secure({:?})", self.raw)
    }
}

/// What a look at a session that is being agreed came to. [`Secure::agree_now`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Agreeing {
    /// The session is agreed, or there is none over the connection.
    Agreed,
    /// The client has more to send. `write`: the session has something for it that the connection had no room
    /// for.
    Waits { write: bool },
    /// The session failed or the connection ended. What the session had to say about it was written as far as
    /// there was room.
    Over,
}

fn broken(e: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("tls: {e}"))
}

impl Secure {
    pub(crate) fn raw(&self) -> &Sock {
        &self.raw
    }

    /// Writes what the session has to send. `writing` is held by the caller.
    fn send(&self, deadline: Instant) -> io::Result<()> {
        let mut out = Vec::new();
        {
            let mut conn = self.conn.lock().unwrap();
            while conn.wants_write() {
                conn.write_tls(&mut out)?;
            }
        }
        if out.is_empty() {
            return Ok(());
        }
        self.raw.write_all_by(&out, deadline)
    }

    /// Has the connection never wait. After it only [`Secure::read_now`], [`Secure::write_now`] and
    /// [`Secure::flush_now`] read and write, and a closing writes what there is room for.
    pub(crate) fn set_nonblocking(&self) -> io::Result<()> {
        self.raw.set_nonblocking()?;
        self.never_waits.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Writes what the session has for the other side, as far as the connection has room now. True when
    /// nothing of it is left.
    pub(crate) fn flush_now(&self) -> io::Result<bool> {
        let mut unsent = self.unsent.lock().unwrap();
        {
            let mut conn = self.conn.lock().unwrap();
            while conn.wants_write() {
                conn.write_tls(&mut *unsent)?;
            }
        }
        let mut left = 0;
        let gave = loop {
            if left == unsent.len() {
                break Ok(true);
            }
            match self.raw.write_now(&unsent[left..]) {
                Ok(0) => break Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => left += n,
                Err(e) if would_wait(&e) => break Ok(false),
                Err(e) => break Err(e),
            }
        };
        unsent.drain(..left);
        gave
    }

    /// Whether the session has something for the other side that has not left.
    pub(crate) fn unsent(&self) -> bool {
        !self.unsent.lock().unwrap().is_empty() || self.conn.lock().unwrap().wants_write()
    }

    /// The loop says whether a reply has been begun and not all of it has left.
    pub(crate) fn under_way(&self, yes: bool) {
        self.under_way.store(yes, Ordering::SeqCst);
    }

    /// As [`Sock::read_now`]: what the session has now, after giving it what has arrived on the connection.
    /// While the session is being agreed this also writes the server's part of the agreement, as far as there
    /// is room. An error for which [`would_wait`] holds means the session has nothing and neither has the
    /// connection.
    pub(crate) fn read_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut arrived = self.reading.lock().unwrap();
        loop {
            match self.conn.lock().unwrap().read_plain(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                // As in `read_within`: a connection closed without the session's closing has ended.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(0),
                gave => return gave,
            }
            let n = self.raw.read_now(&mut arrived[..])?;
            if n == 0 {
                return Ok(0);
            }
            let fault = self.conn.lock().unwrap().feed(&arrived[..n]).err();
            // The session's answer, and after a fault its last word. What has no room now is written in a
            // later turn.
            let sent = self.flush_now();
            if let Some(fault) = fault {
                return Err(fault);
            }
            sent?;
        }
    }

    /// Agrees the session as far as the bytes that have arrived allow, without a wait: reads the connection,
    /// gives the session what came and writes its answers as far as there is room. Not one byte the client
    /// sent after its part of the agreement is read here: the session keeps what came with it, for the reader.
    /// The thread that agrees sessions calls it (`agree`), before the loop has seen the connection. It holds the
    /// lock of the reading for all of it and the session's own for each step, as [`Secure::read_now`] does.
    pub(crate) fn agree_now(&self) -> Agreeing {
        let mut arrived = self.reading.lock().unwrap();
        loop {
            if !self.conn.lock().unwrap().is_handshaking() {
                // What is left of the server's part leaves in the loop's turns, as any bytes of the session.
                return Agreeing::Agreed;
            }
            if self.flush_now().is_err() {
                return Agreeing::Over;
            }
            let n = match self.raw.read_now(&mut arrived[..]) {
                Ok(0) => return Agreeing::Over,
                Ok(n) => n,
                Err(e) if would_wait(&e) => return Agreeing::Waits { write: self.unsent() },
                Err(_) => return Agreeing::Over,
            };
            let fault = self.conn.lock().unwrap().feed(&arrived[..n]).is_err();
            // The session's answer, and after a fault its last word.
            let sent = self.flush_now();
            if fault || sent.is_err() {
                return Agreeing::Over;
            }
        }
    }

    /// As [`Sock::write_now`]: gives the session bytes to send and says how many it took. It takes none, with
    /// an error for which [`would_wait`] holds, while what it made before has not left: so the session never
    /// holds more than it takes at once. The bytes taken have left the server only when [`Secure::flush_now`]
    /// says nothing is left.
    pub(crate) fn write_now(&self, buf: &[u8]) -> io::Result<usize> {
        if !self.flush_now()? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = self.conn.lock().unwrap().writer().write(buf)?;
        self.flush_now()?;
        Ok(n)
    }

    /// As [`Sock::read_within`]. While the session is being agreed this also writes the server's part of the
    /// agreement, by the same deadline.
    pub(crate) fn read_within(&self, buf: &mut [u8], wait: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let by = Instant::now() + wait;
        let mut arrived = self.reading.lock().unwrap();
        loop {
            match self.conn.lock().unwrap().read_plain(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                // The other side closed the connection without closing the session. To the server that is a
                // connection that has ended, as it is without TLS.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(0),
                gave => return gave,
            }
            let n = self
                .raw
                .read_within(&mut arrived[..], by.saturating_duration_since(Instant::now()))?;
            if n == 0 {
                return Ok(0);
            }
            let (fault, answer) = {
                let mut conn = self.conn.lock().unwrap();
                let fault = conn.feed(&arrived[..n]).err();
                (fault, conn.wants_write())
            };
            if answer {
                // A writer that is at work sends this with what it writes next.
                if let Ok(_writing) = self.writing.try_lock() {
                    let sent = self.send(by);
                    if fault.is_none() {
                        sent?;
                    }
                }
            }
            if let Some(fault) = fault {
                return Err(fault);
            }
        }
    }

    /// As [`Sock::pending`], of the session. What the session holds for the next read comes first: bytes the
    /// other side wrote before it closed the session are bytes, and its closing is the end only once they have
    /// been read. Otherwise what has arrived on the connection is given to the session, once: one look at the
    /// connection, at most one read of it, and nothing is waited for. More that has arrived is for the next
    /// call.
    pub(crate) fn pending(&self) -> Pending {
        if let Some(known) = self.held() {
            return known;
        }
        match self.raw.pending() {
            Pending::Bytes => {}
            other => return other,
        }
        // A read that is under way takes what has arrived.
        let Ok(mut arrived) = self.reading.try_lock() else {
            return Pending::Bytes;
        };
        let n = match self.raw.read_within(&mut arrived[..], Duration::from_millis(1)) {
            Ok(0) => return Pending::End,
            Ok(n) => n,
            Err(e) if crate::sock::timed_out(&e) => return Pending::Nothing,
            Err(_) => return Pending::End,
        };
        // Everything taken from the socket is given to the session before this returns: a byte left behind
        // here would be lost to the next read.
        if self.conn.lock().unwrap().feed(&arrived[..n]).is_err() {
            return Pending::End;
        }
        self.held().unwrap_or(Pending::Nothing)
    }

    /// What the session itself knows without the connection: bytes it holds for the next read, or, with none,
    /// that the other side has closed the session or broken it. `None` when it knows neither.
    pub(crate) fn held(&self) -> Option<Pending> {
        let mut conn = self.conn.lock().unwrap();
        if conn.holds_plain() {
            return Some(Pending::Bytes);
        }
        match conn.process_new_packets() {
            Err(_) => Some(Pending::End),
            Ok(state) if state.plaintext_bytes_to_read() > 0 => Some(Pending::Bytes),
            Ok(state) if state.peer_has_closed() => Some(Pending::End),
            Ok(_) => None,
        }
    }

    /// As [`Sock::write_all_by`].
    pub(crate) fn write_all_by(&self, mut buf: &[u8], deadline: Instant) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap();
        while !buf.is_empty() {
            let n = self.conn.lock().unwrap().writer().write(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buf = &buf[n..];
            self.send(deadline)?;
        }
        Ok(())
    }

    /// Closing the writing side tells the other side that the session is closed, as Go's `CloseWrite` and
    /// `Close` do, unless a write is under way; that write is ended by the closing of the connection, as in Go.
    ///
    /// The loop's connection writes the notice only if there is room for it now, and not at all while a reply
    /// is under way or before the session is agreed, as Go's `Close` sends none then.
    pub(crate) fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if self.never_waits.load(Ordering::SeqCst) {
            if !matches!(how, Shutdown::Read) && !self.under_way.load(Ordering::SeqCst) && !self.unsent() {
                let agreed = {
                    let mut conn = self.conn.lock().unwrap();
                    let agreed = !conn.is_handshaking();
                    if agreed {
                        conn.send_close_notify();
                    }
                    agreed
                };
                if agreed {
                    let _ = self.flush_now();
                }
            }
            return self.raw.shutdown(how);
        }
        if !matches!(how, Shutdown::Read) {
            if let Ok(_writing) = self.writing.try_lock() {
                self.conn.lock().unwrap().send_close_notify();
                let _ = self.send(Instant::now() + GOODBYE);
            }
        }
        self.raw.shutdown(how)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
    use rustls::pki_types::ServerName;
    use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, SupportedProtocolVersion};
    use std::os::unix::net::UnixStream;

    use crate::sock::{wait_for_many, Asked};

    /// The names of the threads that gave bytes to a session that was not agreed yet, in this process: for the
    /// test that says which thread of the server does the arithmetic of an agreement.
    static AGREEING: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub(super) fn agreeing_here() {
        let name = std::thread::current().name().unwrap_or("").to_string();
        let mut names = AGREEING.lock().unwrap();
        if !names.contains(&name) {
            names.push(name);
        }
    }

    /// Whether a thread of that name has given bytes to a session that was not agreed yet.
    pub(crate) fn agreed_on(name: &str) -> bool {
        AGREEING.lock().unwrap().iter().any(|n| n == name)
    }

    /// One value of DER: the tag, the length, the bytes.
    fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        let mut out = vec![tag];
        match len {
            0..=127 => out.push(len as u8),
            128..=255 => out.extend([0x81, len as u8]),
            _ => out.extend([0x82, (len >> 8) as u8, len as u8]),
        }
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    }

    fn pem_of(label: &str, bytes: &[u8]) -> Vec<u8> {
        let text = dostoevsky_format::base64::encode(bytes);
        let mut out = format!("-----BEGIN {label}-----\n");
        for line in text.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap());
            out.push('\n');
        }
        out.push_str(&format!("-----END {label}-----\n"));
        out.into_bytes()
    }

    /// A certificate made for one test, with its key.
    pub(crate) struct Made {
        pub(crate) cert_pem: Vec<u8>,
        pub(crate) key_pem: Vec<u8>,
        cert: Vec<u8>,
    }

    /// A new P-256 key and a certificate for `localhost` and 127.0.0.1 that it signs itself, good from 2026 to
    /// the end of 2049. Go's tests take theirs from `httptest`.
    pub(crate) fn made() -> Made {
        let rng = SystemRandom::new();
        made_from(&EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap())
    }

    /// `made`, for a key given as ring writes it (PKCS #8).
    fn made_from(key: &ring::pkcs8::Document) -> Made {
        const ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
        const EC_KEY: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
        const P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
        const COMMON_NAME: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];
        const ALT_NAME: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key.as_ref(), &rng).unwrap();
        let signed_with = der(0x30, &[ECDSA_SHA256]);
        let name = der(
            0x30,
            &[&der(0x31, &[&der(0x30, &[COMMON_NAME, &der(0x0c, &[b"localhost"])])])],
        );
        let valid = der(
            0x30,
            &[&der(0x17, &[b"260101000000Z"]), &der(0x17, &[b"491231235959Z"])],
        );
        let public = der(
            0x30,
            &[
                &der(0x30, &[EC_KEY, P256]),
                &der(0x03, &[&[0], pair.public_key().as_ref()]),
            ],
        );
        let names = der(0x30, &[&der(0x82, &[b"localhost"]), &der(0x87, &[&[127, 0, 0, 1]])]);
        let extensions = der(0xa3, &[&der(0x30, &[&der(0x30, &[ALT_NAME, &der(0x04, &[&names])])])]);
        let body = der(
            0x30,
            &[
                &der(0xa0, &[&[0x02, 0x01, 0x02]]),
                &[0x02, 0x01, 0x01],
                &signed_with,
                &name,
                &valid,
                &name,
                &public,
                &extensions,
            ],
        );
        let signature = pair.sign(&rng, &body).unwrap();
        let cert = der(0x30, &[&body, &signed_with, &der(0x03, &[&[0], signature.as_ref()])]);
        Made {
            cert_pem: pem_of("CERTIFICATE", &cert),
            key_pem: pem_of("PRIVATE KEY", key.as_ref()),
            cert,
        }
    }

    impl Made {
        pub(crate) fn tls(&self) -> Tls {
            Tls::from_pem(&self.cert_pem, &self.key_pem).unwrap()
        }

        fn config(&self, versions: &[&'static SupportedProtocolVersion]) -> ClientConfig {
            let mut roots = RootCertStore::empty();
            roots.add(CertificateDer::from(self.cert.clone())).unwrap();
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(versions)
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth()
        }

        /// A client's session over `nc` that trusts this certificate, for the versions given.
        pub(crate) fn client_for(
            &self,
            nc: UnixStream,
            versions: &[&'static SupportedProtocolVersion],
            protocols: &[&[u8]],
        ) -> StreamOwned<ClientConnection, UnixStream> {
            let mut config = self.config(versions);
            config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
            let name = ServerName::try_from("localhost").unwrap();
            StreamOwned::new(ClientConnection::new(Arc::new(config), name).unwrap(), nc)
        }

        /// A client's session over `nc` that trusts this certificate.
        pub(crate) fn client(&self, nc: UnixStream) -> StreamOwned<ClientConnection, UnixStream> {
            self.client_for(nc, rustls::ALL_VERSIONS, &[])
        }
    }

    fn pair() -> (UnixStream, UnixStream) {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
        (near, far)
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(20)
    }

    /// The server's side: reads five bytes, answers with them reversed and a megabyte, then closes its side.
    fn serve(sock: Sock) -> std::thread::JoinHandle<io::Result<()>> {
        std::thread::spawn(move || {
            let mut asked = [0u8; 5];
            sock.read_full_by(&mut asked, soon())?;
            asked.reverse();
            sock.write_all_by(&asked, soon())?;
            sock.write_all_by(&vec![7u8; 1 << 20], soon())?;
            sock.shutdown(Shutdown::Write)?;
            // The client's closing of its side is the end of what is read.
            let mut more = [0u8; 16];
            match sock.read_within(&mut more, Duration::from_secs(20))? {
                0 => Ok(()),
                n => Err(io::Error::other(format!("{n} bytes after the end"))),
            }
        })
    }

    #[test]
    fn a_session_carries_the_bytes_both_ways_in_both_versions() {
        crate::testing::limit();
        let made = made();
        for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
            let (near, far) = pair();
            let served = serve(made.tls().over(Sock::Unix(far)).unwrap());
            let mut c = made.client_for(near, versions, &[]);
            c.write_all(b"hello").unwrap();
            let mut got = Vec::new();
            c.read_to_end(&mut got).unwrap();
            assert_eq!(&got[..5], b"olleh");
            assert_eq!(got.len(), 5 + (1 << 20));
            assert!(got[5..].iter().all(|b| *b == 7));
            assert_eq!(c.conn.protocol_version(), Some(versions[0].version));
            c.conn.send_close_notify();
            c.flush().unwrap();
            served.join().unwrap().unwrap();
        }
    }

    /// A caller that writes its next request and then closes its side of the session is still there: what it
    /// wrote is reported, again and again, until it has been read, and only then the closing.
    #[test]
    fn bytes_written_before_the_closing_are_reported_before_it() {
        crate::testing::limit();
        let made = made();
        for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
            let (near, far) = pair();
            let sock = Arc::new(made.tls().over(Sock::Unix(far)).unwrap());
            let reading = sock.clone();
            let agreeing = std::thread::spawn(move || {
                let mut first = [0u8; 1];
                reading.read_full_by(&mut first, soon())
            });
            let mut c = made.client_for(near, versions, &[]);
            c.write_all(b"a").unwrap();
            c.flush().unwrap();
            agreeing.join().unwrap().unwrap();

            c.write_all(b"next").unwrap();
            c.conn.send_close_notify();
            c.flush().unwrap();
            let until = soon();
            let mut seen = sock.pending();
            while seen == Pending::Nothing {
                assert!(Instant::now() < until, "nothing arrived");
                std::thread::sleep(Duration::from_millis(1));
                seen = sock.pending();
            }
            assert_eq!(seen, Pending::Bytes);
            // The closing may come in a read of its own; the bytes are still what is there.
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(sock.pending(), Pending::Bytes);
            assert_eq!(sock.pending(), Pending::Bytes);
            let mut next = [0u8; 4];
            sock.read_full_by(&mut next, soon()).unwrap();
            assert_eq!(&next, b"next");
            let mut seen = sock.pending();
            while seen == Pending::Nothing {
                assert!(Instant::now() < until, "the closing did not arrive");
                std::thread::sleep(Duration::from_millis(1));
                seen = sock.pending();
            }
            assert_eq!(seen, Pending::End);
        }
    }

    #[test]
    fn a_reader_and_a_writer_share_a_session() {
        crate::testing::limit();
        let made = made();
        let (near, far) = pair();
        let sock = Arc::new(made.tls().over(Sock::Unix(far)).unwrap());
        let reading = sock.clone();
        let (agreed, when_agreed) = std::sync::mpsc::channel();
        // The reader agrees the session and then waits for a byte that comes late, while the writer writes.
        let reader = std::thread::spawn(move || {
            let mut first = [0u8; 1];
            reading.read_full_by(&mut first, soon())?;
            agreed.send(()).unwrap();
            let mut last = [0u8; 1];
            reading.read_full_by(&mut last, soon())?;
            Ok::<_, io::Error>([first[0], last[0]])
        });
        let mut c = made.client(near);
        c.write_all(b"a").unwrap();
        let mut got = vec![0u8; 3 << 20];
        // The server writes nothing before the session is agreed, here as in its own use of a connection.
        when_agreed.recv().unwrap();
        let writing = sock.clone();
        let writer = std::thread::spawn(move || writing.write_all_by(&vec![9u8; 3 << 20], soon()));
        c.read_exact(&mut got).unwrap();
        assert!(got.iter().all(|b| *b == 9));
        writer.join().unwrap().unwrap();
        c.write_all(b"z").unwrap();
        assert_eq!(reader.join().unwrap().unwrap(), *b"az");
    }

    #[test]
    fn a_client_without_tls_is_ended_and_a_read_keeps_its_deadline() {
        crate::testing::limit();
        let made = made();
        let (mut near, far) = pair();
        let sock = made.tls().over(Sock::Unix(far)).unwrap();
        near.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut buf = [0u8; 16];
        let e = sock.read_within(&mut buf, Duration::from_secs(20)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");

        // A client that says nothing: the read ends when its time is up.
        let (_near, far) = pair();
        let sock = made.tls().over(Sock::Unix(far)).unwrap();
        let began = Instant::now();
        let e = sock.read_within(&mut buf, Duration::from_millis(100)).unwrap_err();
        assert!(crate::sock::timed_out(&e), "{e}");
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_client_that_does_not_trust_the_certificate_gets_no_session() {
        crate::testing::limit();
        let (made, other) = (made(), made());
        let (near, far) = pair();
        let sock = made.tls().over(Sock::Unix(far)).unwrap();
        let served = std::thread::spawn(move || {
            let mut buf = [0u8; 16];
            sock.read_within(&mut buf, Duration::from_secs(20))
        });
        let mut c = other.client(near);
        assert!(c.write_all(b"hello").and_then(|()| c.flush()).is_err());
        drop(c);
        // The server reads the client's refusal, or the end of the connection.
        assert!(!matches!(served.join().unwrap(), Ok(n) if n > 0));
    }

    #[test]
    fn a_certificate_and_a_key_are_read_as_go_reads_them() {
        crate::testing::limit();
        let (made, other) = (made(), made());
        assert!(Tls::from_pem(&made.cert_pem, &made.key_pem).is_ok());
        // Two certificates in one file are a chain; text around them is passed over.
        let mut chain = b"a note\n".to_vec();
        chain.extend_from_slice(&made.cert_pem);
        chain.extend_from_slice(&other.cert_pem);
        assert!(Tls::from_pem(&chain, &made.key_pem).is_ok());
        let refused = |cert: &[u8], key: &[u8]| Tls::from_pem(cert, key).unwrap_err();
        assert_eq!(
            refused(b"", &made.key_pem),
            "tls: failed to find any PEM data in certificate input"
        );
        assert_eq!(
            refused(&made.cert_pem, b"no key"),
            "tls: failed to find any PEM data in key input"
        );
        assert_eq!(
            refused(&made.cert_pem, &other.key_pem),
            "tls: private key does not match public key"
        );
        assert_eq!(
            Tls::load(Path::new("/nonexistent/cert.pem"), Path::new("/nonexistent/key.pem")).unwrap_err(),
            "open /nonexistent/cert.pem: no such file or directory"
        );
    }

    const EC_PUBLIC_KEY_OID: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const P256_OID: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

    /// A P-256 key whose private scalar begins with a zero byte (one key in 256), with the certificate made for
    /// it, its scalar (32 bytes) and its public key (65). Written by a program that drops leading zeros, as
    /// OpenSSL once did and the `openssl` command of macOS still does, the scalar takes 31 bytes.
    fn made_with_a_leading_zero() -> (Made, Vec<u8>, Vec<u8>) {
        let rng = SystemRandom::new();
        loop {
            let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            let bytes = key.as_ref();
            // ring's own PKCS #8 for P-256: the 32-byte scalar follows `04 20` at byte 36.
            assert_eq!(&bytes[34..36], &[0x04, 0x20], "ring's PKCS #8 layout");
            if bytes[36] == 0 {
                let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, bytes, &rng).unwrap();
                return (
                    made_from(&key),
                    bytes[36..68].to_vec(),
                    pair.public_key().as_ref().to_vec(),
                );
            }
        }
    }

    /// An `ECPrivateKey` (RFC 5915), with the curve named inside it or not (inside a PKCS #8 it is named outside).
    fn ec_private_key(scalar: &[u8], public: &[u8], named: bool) -> Vec<u8> {
        let mut parts = vec![vec![0x02, 0x01, 0x01], der(0x04, &[scalar])];
        if named {
            parts.push(der(0xa0, &[P256_OID]));
        }
        parts.push(der(0xa1, &[&der(0x03, &[&[0], public])]));
        der(0x30, &parts.iter().map(|p| &p[..]).collect::<Vec<_>>())
    }

    /// The same key wrapped as PKCS #8 (RFC 5208).
    fn pkcs8_of(scalar: &[u8], public: &[u8]) -> Vec<u8> {
        let algorithm = der(0x30, &[EC_PUBLIC_KEY_OID, P256_OID]);
        der(
            0x30,
            &[
                &[0x02, 0x01, 0x00],
                &algorithm,
                &der(0x04, &[&ec_private_key(scalar, public, false)]),
            ],
        )
    }

    /// Go reads a private scalar written shorter than the curve's size (OpenSSL used to drop its leading zeros)
    /// or with leading zeros past it, and so does this server: `x509.ParseECPrivateKey` pads or strips them. A
    /// key that `openssl` of macOS writes one time in 256 has the short form, in both of its wrappers.
    #[test]
    fn a_key_with_a_short_or_padded_scalar_is_read_as_go_reads_it() {
        crate::testing::limit();
        let (made, scalar, public) = made_with_a_leading_zero();
        assert_eq!((scalar.len(), scalar[0]), (32, 0));
        let short = &scalar[1..];
        let mut padded = vec![0];
        padded.extend_from_slice(&scalar);
        let cases = [
            // The forms that were read before, as the controls.
            ("PKCS #8 as ring writes it", made.key_pem.clone()),
            (
                "SEC1 with the 32-byte scalar",
                pem_of("EC PRIVATE KEY", &ec_private_key(&scalar, &public, true)),
            ),
            (
                "PKCS #8 with the 32-byte scalar",
                pem_of("PRIVATE KEY", &pkcs8_of(&scalar, &public)),
            ),
            // The forms Go reads and this server did not.
            (
                "SEC1 with a 31-byte scalar",
                pem_of("EC PRIVATE KEY", &ec_private_key(short, &public, true)),
            ),
            (
                "PKCS #8 with a 31-byte scalar",
                pem_of("PRIVATE KEY", &pkcs8_of(short, &public)),
            ),
            (
                "SEC1 with a 33-byte scalar",
                pem_of("EC PRIVATE KEY", &ec_private_key(&padded, &public, true)),
            ),
            (
                "PKCS #8 with a 33-byte scalar",
                pem_of("PRIVATE KEY", &pkcs8_of(&padded, &public)),
            ),
        ];
        for (what, key) in &cases {
            let read = Tls::from_pem(&made.cert_pem, key);
            assert!(read.is_ok(), "{what}: {:?}", read.err());
        }
        // The key must still belong to the certificate: another scalar of the same short length is refused.
        let mut other = short.to_vec();
        other[30] ^= 1;
        for key in [
            pem_of("EC PRIVATE KEY", &ec_private_key(&other, &public, true)),
            pem_of("PRIVATE KEY", &pkcs8_of(&other, &public)),
        ] {
            assert!(Tls::from_pem(&made.cert_pem, &key).is_err());
        }
    }

    /// The rewrite of a key's scalar for P-384 (no certificate: the reader is looked at alone, so the keys are
    /// made of bytes) and a scalar too long to be one: SEC1 and PKCS #8 alike.
    #[test]
    fn a_p384_scalar_is_written_at_its_size_and_one_too_long_is_left_alone() {
        crate::testing::limit();
        const P384_OID: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];
        let mut public = vec![0x04];
        public.extend_from_slice(&[0x5a; 96]);
        let sec1 = |scalar: &[u8]| {
            der(
                0x30,
                &[
                    &[0x02, 0x01, 0x01],
                    &der(0x04, &[scalar]),
                    &der(0xa0, &[P384_OID]),
                    &der(0xa1, &[&der(0x03, &[&[0], &public])]),
                ],
            )
        };
        let pkcs8 = |scalar: &[u8]| {
            let inner = der(
                0x30,
                &[
                    &[0x02, 0x01, 0x01],
                    &der(0x04, &[scalar]),
                    &der(0xa1, &[&der(0x03, &[&[0], &public])]),
                ],
            );
            der(
                0x30,
                &[
                    &[0x02, 0x01, 0x00],
                    &der(0x30, &[EC_PUBLIC_KEY_OID, P384_OID]),
                    &der(0x04, &[&inner]),
                ],
            )
        };
        let full: Vec<u8> = (1..=48).collect();
        let short = &full[1..];
        let mut zeroed = full.clone();
        zeroed[0] = 0;
        let mut padded = vec![0];
        padded.extend_from_slice(&full);
        let mut too_long = vec![1];
        too_long.extend_from_slice(&full);
        // A 47-byte scalar and a 49-byte one with a leading zero come out as the 48-byte one.
        let mut at_size = vec![0];
        at_size.extend_from_slice(short);
        assert_eq!(ec_private_key_at_size(&sec1(short), None), Some(sec1(&at_size)));
        assert_eq!(ec_private_key_at_size(&sec1(&padded), None), Some(sec1(&full)));
        assert_eq!(pkcs8_ec_key_at_size(&pkcs8(short)), Some(pkcs8(&at_size)));
        assert_eq!(pkcs8_ec_key_at_size(&pkcs8(&padded)), Some(pkcs8(&full)));
        // At the size already, and too long with a scalar that does not begin with zero: left as it was.
        for key in [sec1(&full), sec1(&zeroed)] {
            assert_eq!(ec_private_key_at_size(&key, None), None);
        }
        for key in [pkcs8(&full), pkcs8(&zeroed)] {
            assert_eq!(pkcs8_ec_key_at_size(&key), None);
        }
        assert_eq!(ec_private_key_at_size(&sec1(&too_long), None), None);
        assert_eq!(pkcs8_ec_key_at_size(&pkcs8(&too_long)), None);
        // The same for P-256: a 33-byte scalar that does not begin with zero is not a scalar of the curve.
        let mut p256_public = vec![0x04];
        p256_public.extend_from_slice(&[0x5a; 64]);
        let mut long256 = vec![1];
        long256.extend(1..=32u8);
        assert_eq!(
            ec_private_key_at_size(&ec_private_key(&long256, &p256_public, true), None),
            None
        );
        assert_eq!(pkcs8_ec_key_at_size(&pkcs8_of(&long256, &p256_public)), None);
    }

    #[test]
    fn http_is_offered_to_a_client_that_names_protocols() {
        crate::testing::limit();
        let made = made();
        for (offered, agreed) in [
            (&[&b"h2"[..], &b"http/1.1"[..]][..], Some(&b"http/1.1"[..])),
            (&[][..], None),
        ] {
            let (near, far) = pair();
            let sock = made.tls().for_http().over(Sock::Unix(far)).unwrap();
            let served = std::thread::spawn(move || {
                let mut asked = [0u8; 1];
                sock.read_full_by(&mut asked, soon())?;
                sock.write_all_by(&asked, soon())
            });
            let mut c = made.client_for(near, rustls::ALL_VERSIONS, offered);
            c.write_all(b"x").unwrap();
            let mut got = [0u8; 1];
            c.read_exact(&mut got).unwrap();
            assert_eq!(c.conn.alpn_protocol(), agreed);
            served.join().unwrap().unwrap();
        }
    }

    /// Closing tells the other side that the session is closed when the writer's turn is free, and only ends
    /// the connection when a write has it: Go's `Close`, which sends no alert while a `Write` is in flight.
    #[test]
    fn a_close_under_a_write_ends_the_connection_and_says_nothing_in_the_session() {
        crate::testing::limit();
        let made = made();
        for held in [false, true] {
            let (near, far) = pair();
            let sock = Arc::new(made.tls().over(Sock::Unix(far)).unwrap());
            let reading = sock.clone();
            let agreeing = std::thread::spawn(move || {
                let mut first = [0u8; 1];
                reading.read_full_by(&mut first, soon())
            });
            let mut c = made.client(near);
            c.write_all(b"a").unwrap();
            c.flush().unwrap();
            agreeing.join().unwrap().unwrap();

            let turn = match &*sock {
                Sock::Tls(secure) if held => Some(secure.writing.lock().unwrap()),
                _ => None,
            };
            sock.shutdown(Shutdown::Both).unwrap();
            drop(turn);
            let end = c.read(&mut [0u8; 1]);
            if held {
                assert_eq!(end.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            } else {
                assert_eq!(end.unwrap(), 0);
            }
        }
    }

    /// Waits as the server's loop does, for something to read or for room to write.
    fn ready(sock: &Sock, read: bool, write: bool) {
        let mut asked = [Asked::new(sock.descriptor(), read, write)];
        wait_for_many(&mut asked, Some(Duration::from_secs(20))).unwrap();
        assert!(asked[0].has(), "nothing in twenty seconds");
    }

    /// Fills `into` as the loop's connection does: what is there now, and a wait when there is nothing.
    fn fill_now(sock: &Sock, into: &mut [u8]) {
        let mut got = 0;
        while got < into.len() {
            match sock.read_now(&mut into[got..]) {
                Ok(0) => panic!("the end after {got} bytes"),
                Ok(n) => got += n,
                Err(e) if would_wait(&e) => {
                    let owed = sock.unsent();
                    ready(sock, true, owed);
                    if owed {
                        sock.flush_now().unwrap();
                    }
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    /// The loop's form of the session, in both versions: the session is agreed and bytes are read without a
    /// wait in any call; a megabyte is written to a client that reads none of it yet, so the session keeps
    /// what the connection has no room for and takes no more; and the rest leaves when the client reads.
    #[test]
    fn a_session_that_never_waits_carries_the_bytes_both_ways_in_both_versions() {
        crate::testing::limit();
        let made = made();
        for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
            let (near, far) = pair();
            let sock = made.tls().over(Sock::Unix(far)).unwrap();
            sock.set_nonblocking().unwrap();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let mut c = made.client_for(near, versions, &[]);
            let client = std::thread::spawn(move || {
                c.write_all(b"hello").unwrap();
                c.flush().unwrap();
                wait.recv().unwrap();
                let mut got = Vec::new();
                c.read_to_end(&mut got).unwrap();
                got
            });
            let mut asked = [0u8; 5];
            fill_now(&sock, &mut asked);
            assert_eq!(&asked, b"hello");

            let reply = vec![7u8; 1 << 20];
            let mut sent = 0;
            let mut told = false;
            while sent < reply.len() {
                match sock.write_now(&reply[sent..]) {
                    Ok(0) => panic!("nothing taken"),
                    Ok(n) => sent += n,
                    Err(e) if would_wait(&e) => {
                        // The client reads nothing yet: the session holds what did not fit.
                        assert!(sock.unsent());
                        if !told {
                            told = true;
                            go.send(()).unwrap();
                        }
                        ready(&sock, false, true);
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            assert!(told, "a megabyte fitted a connection nobody read");
            while !sock.flush_now().unwrap() {
                ready(&sock, false, true);
            }
            assert!(!sock.unsent());
            // The loop's connection says the closing notice only if there is room for it now, and the last of
            // the megabyte may have filled the connection while the client is still reading: so the closing
            // waits here for room. Without the notice the client's read to the end is an error, rightly, and
            // this test failed by it once on a Linux worker.
            ready(&sock, false, true);
            sock.shutdown(Shutdown::Write).unwrap();
            let got = client.join().unwrap();
            assert_eq!(got.len(), 1 << 20);
            assert!(got.iter().all(|b| *b == 7));
        }
    }

    /// The loop's form of a closing: with no reply under way the other side is told that the session is
    /// closed, if there is room to tell it; with a reply under way, or before the session is agreed, the
    /// connection ends and nothing is said, as Go's `Close` says nothing while a `Write` has not returned.
    #[test]
    fn a_closing_that_never_waits_says_nothing_while_a_reply_is_under_way() {
        crate::testing::limit();
        let made = made();
        for under_way in [false, true] {
            let (near, far) = pair();
            let sock = made.tls().over(Sock::Unix(far)).unwrap();
            sock.set_nonblocking().unwrap();
            let mut c = made.client(near);
            let client = std::thread::spawn(move || {
                c.write_all(b"a").unwrap();
                c.flush().unwrap();
                c.read(&mut [0u8; 1])
            });
            fill_now(&sock, &mut [0u8; 1]);
            sock.under_way(under_way);
            sock.shutdown(Shutdown::Both).unwrap();
            let end = client.join().unwrap();
            if under_way {
                assert_eq!(end.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            } else {
                assert_eq!(end.unwrap(), 0);
            }
        }
        // Before the session is agreed there is nothing to close: the client's first read finds the end.
        let (near, far) = pair();
        let sock = made.tls().over(Sock::Unix(far)).unwrap();
        sock.set_nonblocking().unwrap();
        sock.shutdown(Shutdown::Both).unwrap();
        assert!(!sock.unsent());
        let mut c = made.client(near);
        let wrote = c.write_all(b"a").and_then(|()| c.flush());
        let read = c.read(&mut [0u8; 1]);
        assert!(wrote.is_err() || read.is_err(), "{wrote:?} {read:?}");
    }

    /// The session's form of `bytes` as one writer can leave them: a first record of 16384 bytes, the most a
    /// record holds, and the rest in records of 200. The session is agreed already.
    fn in_records(conn: &mut ClientConnection, bytes: &[u8]) -> Vec<u8> {
        let (first, rest) = bytes.split_at(16384);
        let mut wire = Vec::new();
        for piece in std::iter::once(first).chain(rest.chunks(200)) {
            conn.writer().write_all(piece).unwrap();
            while conn.wants_write() {
                conn.write_tls(&mut wire).unwrap();
            }
        }
        wire
    }

    /// Sends `bytes` in those records, and all of them in one write of the connection: more than the 16 KiB a
    /// session holds deciphered can then have arrived before the server reads any of it.
    pub(crate) fn write_in_records(c: &mut StreamOwned<ClientConnection, UnixStream>, bytes: &[u8]) {
        let wire = in_records(&mut c.conn, bytes);
        c.sock.write_all(&wire).unwrap();
    }

    /// A client and a session of the server that have agreed, with no connection between them: what one writes
    /// is given to the other here.
    fn agreed(made: &Made, versions: &[&'static SupportedProtocolVersion]) -> (ClientConnection, Session) {
        let name = ServerName::try_from("localhost").unwrap();
        let mut client = ClientConnection::new(Arc::new(made.config(versions)), name).unwrap();
        let mut session = Session {
            conn: ServerConnection::new(made.tls().0).unwrap(),
            plain: Vec::new(),
            read: 0,
        };
        let mut turns = 0;
        while client.is_handshaking() || session.is_handshaking() {
            turns += 1;
            assert!(turns < 10, "the session is not agreed");
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).unwrap();
            }
            session.feed(&wire).unwrap();
            wire.clear();
            while session.wants_write() {
                session.write_tls(&mut wire).unwrap();
            }
            let mut answer = &wire[..];
            while !answer.is_empty() {
                client.read_tls(&mut answer).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        assert!(!session.holds_plain());
        (client, session)
    }

    /// No connection, so the same on every system: a full record and sixty small ones are given to the session
    /// in pieces of 16 KiB, as a read of the connection gives them. The second piece ends the full record and
    /// holds the small ones, which is more than a session keeps deciphered; all of it is read, in its order.
    #[test]
    fn more_than_a_session_keeps_is_taken_from_it_and_read_in_order() {
        crate::testing::limit();
        let made = made();
        for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
            let (mut client, mut session) = agreed(&made, versions);

            let sent: Vec<u8> = (0..16384 + 60 * 200).map(|i| (i % 251) as u8).collect();
            let wire = in_records(&mut client, &sent);
            for piece in wire.chunks(16 << 10) {
                session.feed(piece).unwrap();
            }
            assert!(session.holds_plain());
            let mut got = Vec::new();
            let mut some = [0u8; 1000];
            loop {
                match session.read_plain(&mut some) {
                    Ok(n) => got.extend_from_slice(&some[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
            assert_eq!(got.len(), sent.len());
            assert!(got == sent, "the bytes are not in their order");
            assert!(!session.holds_plain());
            // More than the session keeps was kept for the reader, and its room is given back.
            assert_eq!(
                session.plain.capacity(),
                0,
                "a session that holds nothing keeps the room of a large record"
            );

            // What comes after is read as before, and the closing after it.
            let mut wire = in_records(&mut client, &sent);
            client.send_close_notify();
            while client.wants_write() {
                client.write_tls(&mut wire).unwrap();
            }
            session.feed(&wire).unwrap();
            let mut again = vec![0u8; sent.len()];
            let mut have = 0;
            while have < again.len() {
                have += session.read_plain(&mut again[have..]).unwrap();
            }
            assert!(again == sent, "the bytes are not in their order");
            assert_eq!(session.read_plain(&mut some).unwrap(), 0);
            assert!(session.plain.capacity() <= KEPT);
        }
    }

    /// The session's form of `bytes`, in records as full as they come. The session is agreed already.
    fn sealed(conn: &mut ClientConnection, bytes: &[u8]) -> Vec<u8> {
        let mut wire = Vec::new();
        for piece in bytes.chunks(16384) {
            conn.writer().write_all(piece).unwrap();
            while conn.wants_write() {
                conn.write_tls(&mut wire).unwrap();
            }
        }
        wire
    }

    /// What a session costs when nothing is to be read. A reader that keeps up, each request read before the
    /// next arrives, is given its bytes by the session itself and nothing is ever kept for it. Requests that
    /// arrive before the one before them was read are kept, and when they have been read the session keeps at
    /// most `KEPT` bytes of room, however much it kept.
    #[test]
    fn a_session_that_has_read_everything_keeps_no_more_than_a_little_room() {
        crate::testing::limit();
        let made = made();
        for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
            let (mut client, mut session) = agreed(&made, versions);
            let read_all = |session: &mut Session| {
                let (mut got, mut some) = (Vec::new(), [0u8; 700]);
                loop {
                    match session.read_plain(&mut some) {
                        Ok(n) => got.extend_from_slice(&some[..n]),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return got,
                        Err(e) => panic!("{e}"),
                    }
                }
            };

            // One request at a time, each read before the next: nothing is kept, at any moment.
            let request: Vec<u8> = (0..512).map(|i| (i % 251) as u8).collect();
            for _ in 0..100 {
                session.feed(&sealed(&mut client, &request)).unwrap();
                assert!(!session.holds_plain());
                assert_eq!(
                    session.plain.capacity(),
                    0,
                    "a reader that keeps up had bytes kept for it"
                );
                assert!(read_all(&mut session) == request);
            }
            assert_eq!(session.plain.capacity(), 0);

            // Requests that arrive before the one before them was read: kept, in their order, and then little
            // of their room.
            let mut sent = Vec::new();
            for i in 0..40u8 {
                let one = vec![i; 300];
                session.feed(&sealed(&mut client, &one)).unwrap();
                sent.extend_from_slice(&one);
            }
            assert!(session.holds_plain());
            assert!(read_all(&mut session) == sent, "the bytes are not in their order");
            assert!(!session.holds_plain());
            assert!(
                session.plain.capacity() <= KEPT,
                "a session that holds nothing keeps {} bytes of room",
                session.plain.capacity()
            );

            // A megabyte that arrives while nothing is read, and is then read: the same.
            let large: Vec<u8> = (0..1 << 20).map(|i| (i % 249) as u8).collect();
            for piece in sealed(&mut client, &large).chunks(16 << 10) {
                session.feed(piece).unwrap();
            }
            assert!(session.plain.capacity() > KEPT);
            assert!(read_all(&mut session) == large, "the bytes are not in their order");
            assert_eq!(
                session.plain.capacity(),
                0,
                "the room of a megabyte is kept by a session that holds nothing"
            );

            // A reader that takes half of what is kept, again and again while more arrives, does not make the
            // room grow with all that ever arrived.
            let piece = vec![7u8; 1000];
            let mut some = [0u8; 600];
            for _ in 0..2000 {
                session.feed(&sealed(&mut client, &piece)).unwrap();
                while session.plain.len() - session.read > 2000 {
                    session.read_plain(&mut some).unwrap();
                }
            }
            assert!(
                session.plain.capacity() <= 64 << 10,
                "two megabytes passed through, about 2 KiB were ever kept at once, and the room is {} bytes",
                session.plain.capacity()
            );
        }
    }
}
