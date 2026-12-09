//! Mirrors `wireserver/conn.go`. Row 11 of the port.
//!
//! Go runs a connection in two goroutines, one that reads frames and one that writes replies, and a goroutine
//! for each read or position request. Here each is a thread. Go sets deadlines on the connection from either
//! goroutine; here the reader keeps the instant its read must end by in the connection's state, where the writer
//! can move it, and looks at it again every [`LOOK`] while no instant is set.

use crate::done::{Done, Ended, Signal};
use crate::pool::Pool;
use crate::sequencer::{partition, Write};
use crate::server::{Server, MAX_FRAME};
use crate::sock::{timed_out, Sock};
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::node::{Cancel, Context};
use dostoevsky_wire::wire::{self, Code, Reply, Type};
use std::collections::{HashMap, VecDeque};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a frame that reuses the id of a reply being written waits for that write to return. A client holding
/// the whole reply may reuse the id before the server's write has returned; one that cannot have it yet may not.
pub(crate) const REUSE_GRACE: Duration = Duration::from_secs(1);

/// How often a reader with no instant to end by looks whether the writer has set one.
const LOOK: Duration = Duration::from_millis(200);

/// What a connection holds for one admitted frame until its reply is written: Go's `request`, with the decoded
/// frame's fields as its own copies.
#[derive(Debug, Clone, Default)]
pub(crate) struct Request {
    pub(crate) typ: Type,
    pub(crate) request_id: u32,
    pub(crate) topic: String,
    pub(crate) partition: u16,
    pub(crate) offset: u64,
    pub(crate) wait_ms: u16,
    pub(crate) group: String,
    pub(crate) key: String,
    pub(crate) message_id: String,
    pub(crate) value: Vec<u8>,
    /// Frame bytes, header included.
    pub(crate) size: usize,
}

fn text(bytes: &[u8]) -> String {
    // What the codec let through is a name, or valid UTF-8.
    String::from_utf8_lossy(bytes).into_owned()
}

impl Request {
    fn of(q: &wire::Request, size: usize) -> Request {
        Request {
            typ: q.typ,
            request_id: q.request_id,
            topic: text(q.topic),
            partition: q.partition,
            offset: q.offset,
            wait_ms: q.wait_ms,
            group: text(q.group),
            key: text(q.key),
            message_id: text(q.message_id),
            value: q.value.to_vec(),
            size,
        }
    }
}

/// A reply waiting to be written.
struct Outgoing {
    frame: Vec<u8>,
    id: u32,
    /// Window bytes to free; 0 for a connection error, which answers no request.
    size: usize,
    /// Holds a maximum frame of the reply pools.
    budget: bool,
    /// Close after writing it.
    fatal: bool,
    ready: Instant,
}

#[derive(Default)]
struct State {
    closed: bool,
    /// A connection error is queued; nothing may follow it.
    failed: bool,
    /// Part of a frame has arrived.
    in_frame: bool,
    /// Unanswered requests.
    count: usize,
    /// Their frame bytes.
    bytes: usize,
    /// Unanswered ids; true while the reply is being written.
    ids: HashMap<u32, bool>,
    queue: VecDeque<Outgoing>,
    /// When the read between frames must end; none while a request is unanswered. Go's read deadline.
    read_by: Option<Instant>,
}

pub(crate) struct Conn {
    s: Arc<Server>,
    sock: Arc<Sock>,
    /// Go's `ctx`, for the store.
    ctx: Context,
    cancel: Cancel,
    /// Go's `ctx.Done()`, for those who wait here.
    done: Done,
    /// This connection's share of the reply pool.
    replies: Pool,
    /// A reply was queued.
    wake: Arc<Signal>,
    /// Window was given back.
    freed: Arc<Signal>,
    state: Mutex<State>,
}

/// Why reading ended.
enum End {
    /// The connection ends after an ERROR with request_id 0. Go's `connError`.
    Fatal(Code),
    /// The connection is over, or its time was up.
    Over,
}

impl From<std::io::Error> for End {
    fn from(_: std::io::Error) -> End {
        End::Over
    }
}

/// The reader's buffer. Go's `bufio.Reader` of 4096 bytes.
struct Buffered<'a> {
    sock: &'a Sock,
    buf: Box<[u8; 4096]>,
    at: usize,
    end: usize,
}

impl Buffered<'_> {
    /// Waits for the first byte of a frame. `read_by` gives the instant the wait must end by, as it stands now.
    fn peek(&mut self, read_by: impl Fn() -> Option<Instant>) -> std::io::Result<()> {
        while self.at == self.end {
            let by = read_by();
            let wait = match by {
                Some(by) => by.saturating_duration_since(Instant::now()),
                None => LOOK,
            };
            match self.sock.read_within(&mut self.buf[..], wait) {
                Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => (self.at, self.end) = (0, n),
                // The instant may have been moved while this waited, or there was none.
                Err(e) if timed_out(&e) && read_by().is_none_or(|by| Instant::now() < by) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_full(&mut self, into: &mut [u8], deadline: Instant) -> std::io::Result<()> {
        let held = (self.end - self.at).min(into.len());
        into[..held].copy_from_slice(&self.buf[self.at..self.at + held]);
        self.at += held;
        // As Go's reader does, what is still missing is read straight into its place.
        self.sock.read_full_by(&mut into[held..], deadline)
    }
}

/// Maps a store error to the protocol's codes. Anything unknown is a storage failure; no message is sent.
pub(crate) fn code(e: &Error) -> Code {
    for (kind, code) in [
        (Kind::Invalid, Code::INVALID),
        (Kind::Owner, Code::WRONG_OWNER),
        (Kind::Conflict, Code::CONFLICT),
        (Kind::Expired, Code::EXPIRED),
        (Kind::Limit, Code::LIMIT),
        (Kind::Closed, Code::CLOSED),
    ] {
        if e.is(kind) {
            return code;
        }
    }
    match ended(e) {
        Some(Ended::DeadlineExceeded) => Code::TIMEOUT,
        Some(Ended::Canceled) => Code::CANCELED,
        None => Code::STORAGE_FAILURE,
    }
}

/// Whether the error is what the core gives for a context that has ended, and which.
fn ended(e: &Error) -> Option<Ended> {
    match e.to_string().as_str() {
        "context deadline exceeded" => Some(Ended::DeadlineExceeded),
        "context canceled" => Some(Ended::Canceled),
        _ => None,
    }
}

impl Conn {
    pub(crate) fn new(s: Arc<Server>, sock: Arc<Sock>) -> Arc<Conn> {
        let (ctx, cancel) = Context::with_cancel();
        let c = Conn {
            replies: Pool::new(s.cfg.connection_replies),
            s,
            sock,
            ctx,
            cancel,
            done: Done::new(),
            wake: Signal::new(),
            freed: Signal::new(),
            state: Mutex::new(State::default()),
        };
        // Both waits end when the connection does.
        c.done.watch(&c.wake);
        c.done.watch(&c.freed);
        Arc::new(c)
    }

    pub(crate) fn server(&self) -> &Server {
        &self.s
    }

    /// Reads frames until the connection ends, and returns once its writer has stopped.
    pub(crate) fn run(self: &Arc<Conn>) {
        let writer = {
            let c = self.clone();
            std::thread::Builder::new()
                .name("dostoevsky-replies".into())
                .spawn(move || c.write())
        };
        let Ok(writer) = writer else {
            self.close();
            return;
        };
        match self.read() {
            End::Fatal(reason) => self.fail(reason),
            End::Over => self.close(),
        }
        let _ = writer.join();
        self.close();
    }

    /// Arms the read between frames. It is called with the state held.
    fn idle(&self, state: &mut State) {
        if state.in_frame || state.closed {
            return;
        }
        state.read_by = (state.count == 0).then(|| Instant::now() + self.s.cfg.idle_timeout);
    }

    fn read(self: &Arc<Conn>) -> End {
        let mut br = Buffered {
            sock: &self.sock,
            buf: Box::new([0; 4096]),
            at: 0,
            end: 0,
        };
        let mut header = [0u8; wire::HEADER_SIZE];
        loop {
            {
                let mut state = self.state.lock().unwrap();
                state.in_frame = false;
                self.idle(&mut state);
            }
            if br.peek(|| self.state.lock().unwrap().read_by).is_err() {
                return End::Over;
            }
            let deadline = Instant::now() + self.s.cfg.frame_timeout;
            self.state.lock().unwrap().in_frame = true;
            if br.read_full(&mut header, deadline).is_err() {
                return End::Over;
            }
            if let Err(end) = self.frame(&mut br, &header, deadline) {
                return end;
            }
        }
    }

    /// Admits, reads and dispatches the frame whose header is given. Everything the header can show to be wrong
    /// is refused before anything is taken or allocated for the body.
    fn frame(self: &Arc<Conn>, br: &mut Buffered, header: &[u8], deadline: Instant) -> Result<(), End> {
        let (h, verdict) = wire::parse_header(header);
        if verdict == Err(wire::Error::TooLong) {
            return Err(End::Fatal(Code::LIMIT));
        }
        if verdict.is_err() || h.request_id == 0 || h.typ.0 < Type::PUBLISH.0 || h.typ.0 > Type::PING.0 {
            return Err(End::Fatal(Code::PROTOCOL));
        }
        let size = h.length as usize + wire::HEADER_SIZE;
        let ctx = self.done.until(deadline);
        self.admit(&ctx, h.request_id, size)?;
        if !self.s.requests.take(size, Some(&ctx)) {
            return Err(End::Over);
        }
        let mut body = vec![0u8; h.length as usize];
        if br.read_full(&mut body, deadline).is_err() {
            self.s.requests.give(size);
            return Err(End::Over);
        }
        let (q, verdict) = wire::decode_request(h, &body);
        match verdict {
            Err(wire::Error::Request(refused)) => {
                self.s.requests.give(size);
                let reply = Reply {
                    typ: Type::ERROR,
                    request_id: h.request_id,
                    code: refused,
                    ..Default::default()
                };
                self.answer(&reply, size, false);
            }
            Err(_) => {
                self.s.requests.give(size);
                return Err(End::Fatal(Code::PROTOCOL));
            }
            Ok(()) => self.dispatch(Request::of(&q, size)),
        }
        Ok(())
    }

    /// Waits until the frame fits the window. An id stays taken until its reply has been written.
    fn admit(&self, ctx: &Done, id: u32, size: usize) -> Result<(), End> {
        let mut grace: Option<Instant> = None;
        loop {
            let used = {
                let mut state = self.state.lock().unwrap();
                let writing = state.ids.get(&id).copied();
                if writing == Some(false) {
                    return Err(End::Fatal(Code::PROTOCOL));
                }
                if writing.is_none() && state.count < self.s.cfg.window && state.bytes + size <= self.s.cfg.window_bytes
                {
                    state.ids.insert(id, false);
                    state.count += 1;
                    state.bytes += size;
                    return Ok(());
                }
                writing.is_some()
            };
            if !used {
                grace = None;
            } else if grace.is_none() {
                grace = Some(Instant::now() + REUSE_GRACE);
            }
            // The grace has run out. The write may have returned as it did: the id is looked at again, now,
            // and not as it was before the time was read.
            if grace.is_some_and(|by| Instant::now() >= by) {
                if self.state.lock().unwrap().ids.contains_key(&id) {
                    return Err(End::Fatal(Code::PROTOCOL));
                }
                continue;
            }
            if ctx.ended().is_some() {
                return Err(End::Over);
            }
            let by = match (grace, ctx.deadline()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            self.freed.wait(by);
        }
    }

    /// Starts the work. It is called in arrival order, which is the order writes take effect.
    fn dispatch(self: &Arc<Conn>, r: Request) {
        match r.typ {
            Type::PUBLISH | Type::COMMIT => self.s.writes.add(Write { c: self.clone(), r }),
            Type::PING => {
                self.s.requests.give(r.size);
                let reply = Reply {
                    typ: Type::PING_OK,
                    request_id: r.request_id,
                    ..Default::default()
                };
                self.answer(&reply, r.size, false);
            }
            _ => {
                // The request is its own copy and carries no value, so the frame is no longer held.
                self.s.requests.give(r.size);
                if !self.s.read_tasks.try_take() {
                    self.refuse(&r, &dostoevsky_core::node::limit());
                    return;
                }
                self.s.wg.add();
                let c = self.clone();
                let task = r.clone();
                let started = std::thread::Builder::new()
                    .name("dostoevsky-read".into())
                    .spawn(move || {
                        // Given back in this order when the task ends, however it ends.
                        let _counted = Counted(&c.s);
                        if task.typ == Type::READ {
                            c.serve_read(&task);
                        } else {
                            c.serve_position(&task);
                        }
                    });
                if started.is_err() {
                    // The system has no thread to give: the request is over the server's limits.
                    drop(Counted(&self.s));
                    self.refuse(&r, &dostoevsky_core::node::limit());
                }
            }
        }
    }

    /// Takes a whole maximum frame, from this connection's share and then from the server's pool.
    fn reserve(&self) -> bool {
        if !self.replies.take(MAX_FRAME, Some(&self.done)) {
            return false;
        }
        if !self.s.replies.take(MAX_FRAME, Some(&self.done)) {
            self.replies.give(MAX_FRAME);
            return false;
        }
        true
    }

    fn unreserve(&self) {
        self.s.replies.give(MAX_FRAME);
        self.replies.give(MAX_FRAME);
    }

    pub(crate) fn refuse(&self, r: &Request, e: &Error) {
        let reply = Reply {
            typ: Type::ERROR,
            request_id: r.request_id,
            code: code(e),
            ..Default::default()
        };
        self.answer(&reply, r.size, false);
    }

    fn serve_read(&self, r: &Request) {
        let (p, offset) = (partition(r), r.offset as i64);
        let empty = Reply {
            typ: Type::READ_OK,
            request_id: r.request_id,
            ..Default::default()
        };
        let mut full = false; // no slot to wait in
        if r.wait_ms > 0 {
            if self.s.waits.try_take() {
                // Wait without holding any reply budget.
                let ctx = self
                    .ctx
                    .until(Instant::now() + Duration::from_millis(u64::from(r.wait_ms)));
                let waited = self.s.store.wait_for(&ctx, &p, offset);
                self.s.waits.give();
                match waited {
                    Err(e) if ended(&e) == Some(Ended::DeadlineExceeded) => {
                        self.answer(&empty, r.size, false);
                        return;
                    }
                    Err(e) => {
                        self.refuse(r, &e);
                        return;
                    }
                    Ok(()) => {}
                }
            } else {
                full = true; // a record that is already there is still served
            }
        }
        if !self.reserve() {
            return; // the connection is closing
        }
        let rec = match self.s.store.read(&self.ctx, &p, offset, false) {
            Ok(rec) => rec,
            Err(e) => {
                self.unreserve();
                if e.is(Kind::Empty) && full {
                    self.refuse(r, &dostoevsky_core::node::limit());
                } else if e.is(Kind::Empty) {
                    self.answer(&empty, r.size, false);
                } else {
                    self.refuse(r, &e);
                }
                return;
            }
        };
        let reply = Reply {
            typ: Type::READ_OK,
            request_id: r.request_id,
            found: true,
            partition: rec.number as u16,
            offset: rec.offset as u64,
            // Go's `UnixNano`, whose arithmetic wraps for a time it cannot hold.
            time: rec
                .time
                .seconds
                .wrapping_mul(1_000_000_000)
                .wrapping_add(i64::from(rec.time.nanoseconds)),
            key: rec.key.as_bytes(),
            message_id: rec.id.as_bytes(),
            value: rec.value.get().unwrap_or_default(),
            ..Default::default()
        };
        self.answer(&reply, r.size, true);
    }

    fn serve_position(&self, r: &Request) {
        if !self.reserve() {
            return;
        }
        let pos = match self.s.store.position(&self.ctx, &partition(r), &r.group) {
            Ok(pos) => pos,
            Err(e) => {
                self.unreserve();
                self.refuse(r, &e);
                return;
            }
        };
        let reply = Reply {
            typ: Type::POSITION_OK,
            request_id: r.request_id,
            offset: pos.next as u64,
            value: pos.state.as_deref().unwrap_or_default(),
            ..Default::default()
        };
        self.answer(&reply, r.size, true);
    }

    /// Queues the reply to an admitted request. It never blocks.
    pub(crate) fn answer(&self, p: &Reply, size: usize, budget: bool) {
        let mut frame = Vec::new();
        if wire::append_reply(&mut frame, p).is_err() {
            // A stored record the protocol cannot carry.
            frame.clear();
            let failure = Reply {
                typ: Type::ERROR,
                request_id: p.request_id,
                code: Code::STORAGE_FAILURE,
                ..Default::default()
            };
            let _ = wire::append_reply(&mut frame, &failure);
        }
        {
            let mut state = self.state.lock().unwrap();
            if !state.closed && !state.failed {
                state.queue.push_back(Outgoing {
                    frame,
                    id: p.request_id,
                    size,
                    budget,
                    fatal: false,
                    ready: Instant::now(),
                });
                drop(state);
                self.wake.poke();
                return;
            }
        }
        if budget {
            self.unreserve();
        }
    }

    /// Queues the connection error behind the replies already waiting.
    fn fail(&self, reason: Code) {
        let mut frame = Vec::new();
        let error = Reply {
            typ: Type::ERROR,
            code: reason,
            ..Default::default()
        };
        let _ = wire::append_reply(&mut frame, &error);
        {
            let mut state = self.state.lock().unwrap();
            if !state.closed {
                state.failed = true;
                state.queue.push_back(Outgoing {
                    frame,
                    id: 0,
                    size: 0,
                    budget: false,
                    fatal: true,
                    ready: Instant::now(),
                });
            }
        }
        self.wake.poke();
    }

    /// Sends replies in the order they became ready.
    fn write(&self) {
        loop {
            let next = {
                let mut state = self.state.lock().unwrap();
                if state.closed {
                    return;
                }
                let next = state.queue.pop_front();
                if let Some(o) = &next {
                    if o.size > 0 {
                        state.ids.insert(o.id, true);
                    }
                }
                next
            };
            let Some(o) = next else {
                if self.done.ended().is_some() {
                    self.close();
                } else {
                    self.wake.wait(None);
                }
                continue;
            };
            let wrote = self.sock.write_all_by(&o.frame, o.ready + self.s.cfg.reply_timeout);
            if wrote.is_err() {
                // The reply cannot be delivered: keep no unsent output for the connection.
                self.sock.discard_unsent();
            }
            self.written(&o);
            if wrote.is_ok() && o.fatal {
                self.linger();
            }
            if wrote.is_err() || o.fatal {
                self.close();
                return;
            }
        }
    }

    /// Gives back what a reply held.
    fn written(&self, o: &Outgoing) {
        if o.budget {
            self.unreserve();
        }
        if o.size == 0 {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            state.ids.remove(&o.id);
            state.count -= 1;
            state.bytes -= o.size;
            if state.count == 0 {
                self.idle(&mut state);
            }
        }
        self.freed.poke();
    }

    /// Lets a connection error reach the client: closing with unread input can reset the connection and lose it.
    fn linger(&self) {
        if self.sock.shutdown(Shutdown::Write).is_err() {
            return;
        }
        let by = Instant::now() + Duration::from_secs(1);
        let mut unread = vec![0u8; 16 << 10];
        let mut left = MAX_FRAME;
        while left > 0 {
            let want = left.min(unread.len());
            match self
                .sock
                .read_within(&mut unread[..want], by.saturating_duration_since(Instant::now()))
            {
                Ok(n) if n > 0 => left -= n,
                _ => return,
            }
        }
    }

    /// Ends the connection once: waiting reads stop and unsent replies are dropped.
    pub(crate) fn close(&self) {
        let dropped = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            state.closed = true;
            std::mem::take(&mut state.queue)
        };
        self.cancel.cancel();
        self.done.close();
        for o in dropped {
            if o.budget {
                self.unreserve();
            }
        }
        let _ = self.sock.shutdown(Shutdown::Both);
    }
}

/// A read or position task that the server counts: its slot and its place among what a close waits for are given
/// back when this is dropped.
struct Counted<'a>(&'a Server);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.read_tasks.give();
        self.0.wg.done();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_core::node;

    /// Go's `TestErrorCodes`.
    #[test]
    fn error_codes() {
        crate::testing::limit();
        for (e, want) in [
            (node::invalid(), Code::INVALID),
            (node::not_owner(), Code::WRONG_OWNER),
            (node::conflict(), Code::CONFLICT),
            (node::expired(), Code::EXPIRED),
            (node::limit(), Code::LIMIT),
            (node::journal_full(), Code::LIMIT),
            (node::closed(), Code::CLOSED),
            (Context::with_timeout(Duration::ZERO).err().unwrap_err(), Code::TIMEOUT),
            (Error::other("disk on fire"), Code::STORAGE_FAILURE),
            (node::empty(), Code::STORAGE_FAILURE),
        ] {
            assert_eq!(code(&e), want, "{e}");
        }
        let (ctx, cancel) = Context::with_cancel();
        cancel.cancel();
        assert_eq!(code(&ctx.err().unwrap_err()), Code::CANCELED);
    }
}
