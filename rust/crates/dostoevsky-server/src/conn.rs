//! Mirrors `wireserver/conn.go`. Row 11 of the port; since the row of the server's loop, without a thread.
//!
//! Go runs a connection in two goroutines, one that reads frames and one that writes replies, and a goroutine
//! for each read or position request. Here a connection has no thread. What Go's reader does between two points
//! at which it may have to wait is a step of [`Conn::turn`], and where Go's reader waits, the connection's
//! [`Phase`] says what for; the server's one loop (`turn`) waits for all connections at once and gives each its
//! turn when it has something to read, room to write, a reply to send, or a deadline that has come. The writer
//! is the other half of the same turn. A read or position request is a task of `reads`.
//!
//! Go sets deadlines on the connection; here each phase holds the instant it must end by, and the loop waits no
//! longer than the earliest of all of them.

use crate::done::Ended;
use crate::pool::{Pool, Tell, Waiting};
use crate::reads::Task;
use crate::sequencer::Write;
use crate::server::{Server, MAX_FRAME};
use crate::sock::{would_wait, Sock};
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::node::{Cancel, Context};
use dostoevsky_wire::wire::{self, Code, Reply, Type, Welcome};
use std::collections::{HashMap, VecDeque};
use std::net::Shutdown;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a frame that reuses the id of a reply being written waits for that write to return. A client holding
/// the whole reply may reuse the id before the server's write has returned; one that cannot have it yet may not.
pub(crate) const REUSE_GRACE: Duration = Duration::from_secs(1);

/// The fixed part of a HELLO, whose last two bytes are the token's length.
const HELLO_FIXED: usize = 10;

/// How many steps one connection takes before the others have their turn again.
const STEPS: usize = 256;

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

/// What other threads change: the replies that are ready, and whether the connection is over.
#[derive(Default)]
struct Shared {
    closed: bool,
    /// A connection error is queued; nothing may follow it.
    failed: bool,
    queue: VecDeque<Outgoing>,
}

/// Where the reading of the connection stands: what Go's reader is doing, or waiting for.
enum Phase {
    /// The HELLO is being read: `need` bytes of it are known to come.
    Hello { got: Vec<u8>, need: usize, by: Instant },
    /// The WELCOME is being written.
    Welcome {
        frame: Vec<u8>,
        sent: usize,
        ok: bool,
        by: Instant,
    },
    /// Between frames. The instant to end by is the connection's `read_by`.
    Idle,
    Header {
        header: [u8; wire::HEADER_SIZE],
        got: usize,
        by: Instant,
    },
    /// The frame waits until it fits the window, or until the reply that has its id has been written.
    Admit {
        h: wire::Header,
        size: usize,
        by: Instant,
        grace: Option<Instant>,
    },
    /// The frame waits for its bytes of the request pool.
    Pool {
        h: wire::Header,
        size: usize,
        by: Instant,
        place: Waiting,
    },
    /// The frame holds `size` bytes of the request pool and its body is being read.
    Body {
        h: wire::Header,
        size: usize,
        body: Vec<u8>,
        got: usize,
        by: Instant,
    },
    /// A connection error is queued or being written; nothing more is read.
    Failed,
    /// The connection error has been written; what the client still sends is read and thrown away.
    Linger { by: Instant, left: usize },
}

/// The reader's buffer. Go's `bufio.Reader` of 4096 bytes.
struct Held {
    buf: Box<[u8; 4096]>,
    at: usize,
    end: usize,
}

impl Held {
    fn is_empty(&self) -> bool {
        self.at == self.end
    }

    /// Reads what the connection has now into the buffer, which is empty.
    fn more(&mut self, sock: &Sock) -> std::io::Result<usize> {
        let n = sock.read_now(&mut self.buf[..])?;
        (self.at, self.end) = (0, n);
        Ok(n)
    }

    /// Gives `into` what is held, or what the connection has now. As Go's reader does, what is missing of
    /// something large is read straight into its place. Nothing given means the other side has closed.
    fn pull(&mut self, sock: &Sock, into: &mut [u8]) -> std::io::Result<usize> {
        if self.is_empty() {
            if into.len() >= self.buf.len() {
                return sock.read_now(into);
            }
            if self.more(sock)? == 0 {
                return Ok(0);
            }
        }
        let held = (self.end - self.at).min(into.len());
        into[..held].copy_from_slice(&self.buf[self.at..self.at + held]);
        self.at += held;
        Ok(held)
    }

    /// Fills `into` from `got` on. False when the connection has no more now.
    fn fill(&mut self, sock: &Sock, into: &mut [u8], got: &mut usize) -> std::io::Result<bool> {
        while *got < into.len() {
            match self.pull(sock, &mut into[*got..]) {
                Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => *got += n,
                Err(e) if would_wait(&e) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }
}

/// What only the loop's thread reads and changes.
struct Mine {
    phase: Phase,
    held: Held,
    /// Unanswered requests.
    count: usize,
    /// Their frame bytes.
    bytes: usize,
    /// Unanswered ids; true while the reply is being written.
    ids: HashMap<u32, bool>,
    /// The reply that is being written, and how much of it has been.
    writing: Option<(Outgoing, usize)>,
    /// When the wait between frames must end; none while a request is unanswered. Go's read deadline.
    read_by: Option<Instant>,
    /// What the connection held when it ended has been given back.
    ended: bool,
}

/// The read and position tasks of a connection that have not ended, each under a number of its own.
#[derive(Default)]
struct Tasks {
    next: u64,
    running: HashMap<u64, Arc<Task>>,
}

pub(crate) struct Conn {
    s: Arc<Server>,
    id: u64,
    sock: Sock,
    /// Go's `ctx`, for the store.
    ctx: Context,
    cancel: Cancel,
    /// This connection's share of the reply pool.
    replies: Pool,
    shared: Mutex<Shared>,
    /// The loop has been told of a reply, or is giving the connection its turn: it need not be told again.
    told: AtomicBool,
    /// Counted among the server's connections that have not authenticated.
    unauthenticated: AtomicBool,
    tasks: Mutex<Tasks>,
    mine: Mutex<Mine>,
}

/// What a connection waits for after a turn.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Wants {
    /// Something to read.
    pub(crate) read: bool,
    /// Room to write.
    pub(crate) write: bool,
    /// The instant at which it must have its turn whatever happens.
    pub(crate) by: Option<Instant>,
    /// Nothing: it gave way to the others and has more to do.
    pub(crate) again: bool,
}

/// What a step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing: it cannot go on until something happens.
    Waits,
    Went,
}

/// How the reading moved in one step.
enum Moved {
    Waits,
    To(Phase),
    /// The connection ends after an ERROR with request_id 0. Go's `connError`.
    Fatal(Code),
    /// The connection is over, or its time was up.
    Over,
}

fn earlier(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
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
    /// A connection that has been accepted and must have authenticated by `by`.
    pub(crate) fn new(s: Arc<Server>, id: u64, sock: Sock, by: Instant) -> Arc<Conn> {
        let (ctx, cancel) = Context::with_cancel();
        Arc::new(Conn {
            replies: Pool::new(s.cfg.connection_replies),
            s,
            id,
            sock,
            ctx,
            cancel,
            shared: Mutex::new(Shared::default()),
            told: AtomicBool::new(false),
            unauthenticated: AtomicBool::new(true),
            tasks: Mutex::new(Tasks::default()),
            mine: Mutex::new(Mine {
                phase: Phase::Hello {
                    got: Vec::new(),
                    need: HELLO_FIXED,
                    by,
                },
                held: Held {
                    buf: Box::new([0; 4096]),
                    at: 0,
                    end: 0,
                },
                count: 0,
                bytes: 0,
                ids: HashMap::new(),
                writing: None,
                read_by: None,
                ended: false,
            }),
        })
    }

    pub(crate) fn server(&self) -> &Server {
        &self.s
    }

    pub(crate) fn context(&self) -> &Context {
        &self.ctx
    }

    /// This connection's share of the reply pool.
    pub(crate) fn share(&self) -> &Pool {
        &self.replies
    }

    pub(crate) fn descriptor(&self) -> RawFd {
        self.sock.descriptor()
    }

    /// [`Sock::agree_now`] of the connection. The thread that agrees sessions calls it, before the loop has given
    /// the connection its first turn; nothing of the connection but its socket is touched.
    pub(crate) fn agree_now(&self) -> crate::tls::Agreeing {
        self.sock.agree_now()
    }

    /// Closes both sides of the connection and writes nothing, whatever is over it.
    pub(crate) fn cut(&self) {
        self.sock.cut();
    }

    pub(crate) fn closed(&self) -> bool {
        self.shared.lock().unwrap().closed
    }

    /// What a pool calls to have the loop give this connection its turn.
    fn telling(&self) -> Tell {
        let (turns, id) = (self.s.turns.clone(), self.id);
        Arc::new(move || turns.tell(id))
    }

    /// The connection has authenticated, or has ended without: it is no longer counted among those that have
    /// not.
    fn greeted(&self) {
        if self.unauthenticated.swap(false, Ordering::SeqCst) {
            self.s.greeted();
        }
    }

    /// Does what the connection can do now, reading and writing, and says what it waits for then. `None` when
    /// the connection has ended and holds nothing any more. Only the loop calls it.
    pub(crate) fn turn(self: &Arc<Conn>) -> Option<Wants> {
        let mut mine = self.mine.lock().unwrap();
        let m = &mut *mine;
        // A reply that is queued while the turn runs is written in it, or seen at its end.
        self.told.store(true, Ordering::SeqCst);
        let mut steps = 0;
        let mut again = loop {
            if self.closed() {
                self.ended(m);
                return None;
            }
            let wrote = self.write(m);
            let read = self.read(m);
            if wrote == Step::Waits && read == Step::Waits {
                break false;
            }
            steps += 1;
            if steps >= STEPS {
                break true;
            }
        };
        self.told.store(false, Ordering::SeqCst);
        // One that was queued after the last look, and before the line above, told nobody.
        again |= m.writing.is_none() && !self.shared.lock().unwrap().queue.is_empty();
        Some(self.wants(m, again))
    }

    fn wants(&self, m: &Mine, again: bool) -> Wants {
        let (read, by) = match &m.phase {
            Phase::Hello { by, .. } | Phase::Header { by, .. } | Phase::Body { by, .. } | Phase::Linger { by, .. } => {
                (true, Some(*by))
            }
            // While a request is unanswered there is no wait between frames to end. Its reply may be written
            // without the loop being told (`write_here`), which starts that wait: so the loop looks again after
            // one such wait at the latest, and finds the instant the wait really ends by, which is later.
            Phase::Idle => (
                true,
                m.read_by
                    .or_else(|| (m.count > 0).then(|| Instant::now() + self.s.cfg.idle_timeout)),
            ),
            Phase::Welcome { by, .. } | Phase::Pool { by, .. } => (false, Some(*by)),
            Phase::Admit { by, grace, .. } => (false, earlier(Some(*by), *grace)),
            Phase::Failed => (false, None),
        };
        let reply_by = m.writing.as_ref().map(|(o, _)| o.ready + self.s.cfg.reply_timeout);
        Wants {
            read,
            write: m.writing.is_some() || matches!(m.phase, Phase::Welcome { .. }) || self.sock.unsent(),
            by: earlier(by, reply_by),
            again,
        }
    }

    /// Arms the wait between frames.
    fn idle(&self, m: &mut Mine) {
        if matches!(m.phase, Phase::Idle) {
            m.read_by = (m.count == 0).then(|| Instant::now() + self.s.cfg.idle_timeout);
        }
    }

    /// One step of the reader.
    fn read(self: &Arc<Conn>, m: &mut Mine) -> Step {
        let now = Instant::now();
        let moved = match &mut m.phase {
            Phase::Hello { by, .. } | Phase::Welcome { by, .. } if now >= *by => Moved::Over,
            Phase::Header { by, .. } | Phase::Body { by, .. } | Phase::Linger { by, .. } if now >= *by => Moved::Over,
            Phase::Hello { got, need, by } => loop {
                if got.len() < *need {
                    let mut filled = got.len();
                    got.resize(*need, 0);
                    // From the connection itself and not through the reader's buffer, which takes what there
                    // is: before a client has authenticated no byte beyond its HELLO is taken, as Go's
                    // `ReadHello` takes none.
                    let gave = loop {
                        if filled == got.len() {
                            break Ok(true);
                        }
                        match self.sock.read_now(&mut got[filled..]) {
                            Ok(0) => break Err(()),
                            Ok(n) => filled += n,
                            Err(e) if would_wait(&e) => break Ok(false),
                            Err(_) => break Err(()),
                        }
                    };
                    got.truncate(filled);
                    match gave {
                        Ok(true) => {}
                        Ok(false) => break Moved::Waits,
                        Err(_) => break Moved::Over,
                    }
                }
                match wire::read_hello(&mut &got[..]) {
                    Ok(h) => break Moved::To(self.welcome(&h, *by)),
                    // The fixed part is good and names a token that has not been read yet.
                    Err(wire::HelloError::Eof | wire::HelloError::UnexpectedEof) if *need == HELLO_FIXED => {
                        *need = HELLO_FIXED + usize::from(u16::from_le_bytes([got[8], got[9]]));
                    }
                    // Go's server closes without a reply.
                    Err(_) => break Moved::Over,
                }
            },
            Phase::Welcome { frame, sent, ok, .. } => loop {
                if *sent == frame.len() {
                    // Over TLS the session has it all; it is written when the session's bytes have left.
                    match self.sock.flush_now() {
                        Ok(true) => {}
                        Ok(false) => break Moved::Waits,
                        Err(_) => break Moved::Over,
                    }
                    self.greeted();
                    break if *ok { Moved::To(Phase::Idle) } else { Moved::Over };
                }
                match self.sock.write_now(&frame[*sent..]) {
                    Ok(0) => break Moved::Over,
                    Ok(n) => *sent += n,
                    Err(e) if would_wait(&e) => break Moved::Waits,
                    Err(_) => break Moved::Over,
                }
            },
            Phase::Idle => {
                let first = if !m.held.is_empty() {
                    Ok(1)
                } else if m.read_by.is_some_and(|by| now >= by) {
                    Ok(0)
                } else {
                    m.held.more(&self.sock)
                };
                match first {
                    Ok(0) => Moved::Over,
                    Ok(_) => Moved::To(Phase::Header {
                        header: [0; wire::HEADER_SIZE],
                        got: 0,
                        by: now + self.s.cfg.frame_timeout,
                    }),
                    Err(e) if would_wait(&e) => Moved::Waits,
                    Err(_) => Moved::Over,
                }
            }
            Phase::Header { header, got, by } => match m.held.fill(&self.sock, &mut header[..], got) {
                Ok(true) => Self::framed(&header[..], *by),
                Ok(false) => Moved::Waits,
                Err(_) => Moved::Over,
            },
            Phase::Admit { h, size, by, grace } => {
                let writing = m.ids.get(&h.request_id).copied();
                let fits = m.count < self.s.cfg.window && m.bytes + *size <= self.s.cfg.window_bytes;
                if writing.is_some() && grace.is_none() {
                    *grace = Some(now + REUSE_GRACE);
                } else if writing.is_none() {
                    *grace = None;
                }
                if writing == Some(false) || grace.is_some_and(|by| now >= by) {
                    // The id is unanswered, or its reply was still being written when the grace ran out.
                    Moved::Fatal(Code::PROTOCOL)
                } else if writing.is_none() && fits {
                    // An id stays taken until its reply has been written.
                    m.ids.insert(h.request_id, false);
                    m.count += 1;
                    m.bytes += *size;
                    match self.s.requests.take_or_wait(*size, || self.telling()) {
                        None => Moved::To(Phase::Body {
                            h: *h,
                            size: *size,
                            body: vec![0; h.length as usize],
                            got: 0,
                            by: *by,
                        }),
                        Some(place) => Moved::To(Phase::Pool {
                            h: *h,
                            size: *size,
                            by: *by,
                            place,
                        }),
                    }
                } else if now >= *by {
                    Moved::Over
                } else {
                    Moved::Waits
                }
            }
            Phase::Pool { h, size, by, place } => {
                if self.s.requests.granted(place) {
                    Moved::To(Phase::Body {
                        h: *h,
                        size: *size,
                        body: vec![0; h.length as usize],
                        got: 0,
                        by: *by,
                    })
                } else if now >= *by {
                    Moved::Over
                } else {
                    Moved::Waits
                }
            }
            Phase::Body { h, size, body, got, .. } => match m.held.fill(&self.sock, &mut body[..], got) {
                Ok(false) => Moved::Waits,
                Err(_) => Moved::Over,
                Ok(true) => {
                    let (h, size) = (*h, *size);
                    let (q, verdict) = wire::decode_request(h, &body[..]);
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
                            Moved::To(Phase::Idle)
                        }
                        Err(_) => {
                            self.s.requests.give(size);
                            Moved::Fatal(Code::PROTOCOL)
                        }
                        Ok(()) => {
                            self.dispatch(Request::of(&q, size));
                            Moved::To(Phase::Idle)
                        }
                    }
                }
            },
            Phase::Failed => Moved::Waits,
            Phase::Linger { left, .. } => loop {
                let want = (*left).min(m.held.buf.len());
                match self.sock.read_now(&mut m.held.buf[..want]) {
                    Ok(n) if n > 0 && n < *left => *left -= n,
                    Err(e) if would_wait(&e) => break Moved::Waits,
                    _ => break Moved::Over,
                }
            },
        };
        match moved {
            Moved::Waits => return Step::Waits,
            Moved::To(phase) => {
                m.phase = phase;
                self.idle(m);
            }
            Moved::Fatal(reason) => {
                // What the phase held has been given back by the step that found the fault.
                m.phase = Phase::Failed;
                self.fail(reason);
            }
            Moved::Over => self.close(),
        }
        Step::Went
    }

    /// Looks at a header. Everything the header can show to be wrong is refused before anything is taken or
    /// allocated for the body.
    fn framed(header: &[u8], by: Instant) -> Moved {
        let (h, verdict) = wire::parse_header(header);
        if verdict == Err(wire::Error::TooLong) {
            return Moved::Fatal(Code::LIMIT);
        }
        if verdict.is_err() || h.request_id == 0 || h.typ.0 < Type::PUBLISH.0 || h.typ.0 > Type::PING.0 {
            return Moved::Fatal(Code::PROTOCOL);
        }
        Moved::To(Phase::Admit {
            h,
            size: h.length as usize + wire::HEADER_SIZE,
            by,
            grace: None,
        })
    }

    /// Answers a HELLO.
    fn welcome(&self, h: &wire::Hello, by: Instant) -> Phase {
        let mut w = Welcome {
            status: wire::authenticate(h, &self.s.cfg.token),
            ..Default::default()
        };
        if w.status == Code::OK {
            w.version = wire::VERSION;
            w.max_body = wire::MAX_BODY as u32;
            w.window = self.s.cfg.window as u16;
            w.window_bytes = self.s.cfg.window_bytes as u32;
        }
        let mut frame = Vec::new();
        wire::append_welcome(&mut frame, &w);
        Phase::Welcome {
            frame,
            sent: 0,
            ok: w.status == Code::OK,
            by,
        }
    }

    /// Starts the work. It is called in arrival order, which is the order writes take effect.
    fn dispatch(self: &Arc<Conn>, r: Request) {
        match r.typ {
            Type::PUBLISH | Type::COMMIT => self.s.writes.add(Write::new(self.clone(), r)),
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
                let task = {
                    let mut tasks = self.tasks.lock().unwrap();
                    tasks.next += 1;
                    let number = tasks.next;
                    let task = Task::new(self.clone(), r, number);
                    tasks.running.insert(number, task.clone());
                    task
                };
                self.s.work.push(task);
            }
        }
    }

    /// A task of this connection has ended.
    pub(crate) fn forget(&self, task: u64) {
        self.tasks.lock().unwrap().running.remove(&task);
    }

    /// Gives back a whole maximum frame of the server's pool and of this connection's share.
    pub(crate) fn unreserve(&self) {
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

    /// Queues the reply to an admitted request. It never blocks.
    pub(crate) fn answer(&self, p: &Reply, size: usize, budget: bool) {
        self.reply(p, size, budget, false);
    }

    /// [`Conn::answer`] for the thread that applies the writes, when the reply is the only one it has: the reply
    /// is written here, if the loop is not giving the connection its turn, and not after the loop has woken up
    /// for it. A lone producer waits for one sleeping thread less on every publish. The loop is told as for any
    /// reply, except when the reply went out whole and the connection is between frames with nothing else to
    /// do (`write_here`): then there is nothing for the loop to see but the wait between frames, which it comes
    /// back for by itself (`wants`), and it is left asleep while the client has the processor.
    pub(crate) fn answer_here(&self, p: &Reply, size: usize) {
        self.reply(p, size, false, true);
    }

    fn reply(&self, p: &Reply, size: usize, budget: bool, here: bool) {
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
            let mut shared = self.shared.lock().unwrap();
            if !shared.closed && !shared.failed {
                shared.queue.push_back(Outgoing {
                    frame,
                    id: p.request_id,
                    size,
                    budget,
                    fatal: false,
                    ready: Instant::now(),
                });
                drop(shared);
                if !self.told.swap(true, Ordering::SeqCst) {
                    // No turn is running and none is due for a reply: nobody else writes until the loop has
                    // been told, which is below.
                    if here && self.write_here() {
                        self.told.store(false, Ordering::SeqCst);
                        // One that was queued after the last look, and before the line above, told nobody.
                        let more = !self.shared.lock().unwrap().queue.is_empty();
                        if !more || self.told.swap(true, Ordering::SeqCst) {
                            return;
                        }
                    }
                    self.s.turns.tell(self.id);
                }
                return;
            }
        }
        if budget {
            self.unreserve();
        }
    }

    /// The writer's steps outside a turn, for [`Conn::answer_here`]. The caller has raised `told`, so no other
    /// reply tells the loop, and tells it itself afterwards; a turn that has begun meanwhile holds `mine`, and
    /// then the reply is left to it. True when the loop need not be told: everything queued was written whole,
    /// and the connection is between frames, with nothing read ahead, so a turn now would find nothing to do.
    /// In any other state (a frame that waits for the room a reply frees, a reply half written, something a
    /// session still owes the other side, an end) the loop has something to see.
    fn write_here(&self) -> bool {
        let Ok(mut mine) = self.mine.try_lock() else {
            return false;
        };
        let m = &mut *mine;
        for _ in 0..STEPS {
            if m.ended || self.closed() || self.write(m) == Step::Waits {
                break;
            }
        }
        !m.ended
            && m.writing.is_none()
            && !self.sock.unsent()
            && matches!(m.phase, Phase::Idle)
            && m.held.is_empty()
            && !self.closed()
            && self.shared.lock().unwrap().queue.is_empty()
    }

    /// Queues the connection error behind the replies already waiting. The loop calls it, in a turn.
    fn fail(&self, reason: Code) {
        let mut frame = Vec::new();
        let error = Reply {
            typ: Type::ERROR,
            code: reason,
            ..Default::default()
        };
        let _ = wire::append_reply(&mut frame, &error);
        let mut shared = self.shared.lock().unwrap();
        if !shared.closed {
            shared.failed = true;
            shared.queue.push_back(Outgoing {
                frame,
                id: 0,
                size: 0,
                budget: false,
                fatal: true,
                ready: Instant::now(),
            });
        }
    }

    /// One step of the writer: sends replies in the order they became ready.
    fn write(&self, m: &mut Mine) -> Step {
        if m.writing.is_none() && self.sock.unsent() && self.sock.flush_now().is_err() {
            // What a session owed the other side outside any reply, its part of the agreement, cannot leave.
            self.close();
            return Step::Went;
        }
        if m.writing.is_none() {
            let next = self.shared.lock().unwrap().queue.pop_front();
            let Some(o) = next else {
                return Step::Waits;
            };
            if o.size > 0 {
                m.ids.insert(o.id, true);
            }
            m.writing = Some((o, 0));
        }
        let Some((o, sent)) = m.writing.as_mut() else {
            return Step::Waits;
        };
        // A reply is written when the connection has all of it. Over TLS the session takes it first, and it is
        // written when the session's bytes have left: until then it is under way, as Go's `Write` has not
        // returned, and holds its place in the window.
        let whole = if Instant::now() >= o.ready + self.s.cfg.reply_timeout {
            false
        } else if *sent < o.frame.len() {
            self.sock.under_way(true);
            match self.sock.write_now(&o.frame[*sent..]) {
                Ok(n) if n > 0 => {
                    *sent += n;
                    return Step::Went;
                }
                Err(e) if would_wait(&e) => return Step::Waits,
                _ => false,
            }
        } else {
            match self.sock.flush_now() {
                Ok(true) => true,
                Ok(false) => return Step::Waits,
                Err(_) => false,
            }
        };
        let Some((o, _)) = m.writing.take() else {
            return Step::Waits;
        };
        if !whole {
            // The reply cannot be delivered: keep no unsent output for the connection.
            self.sock.discard_unsent();
        }
        self.written(m, &o);
        if whole {
            self.sock.under_way(false);
        }
        if whole && o.fatal {
            self.linger(m);
        } else if !whole || o.fatal {
            self.close();
        }
        Step::Went
    }

    /// Gives back what a reply held.
    fn written(&self, m: &mut Mine, o: &Outgoing) {
        if o.budget {
            self.unreserve();
        }
        if o.size == 0 {
            return;
        }
        m.ids.remove(&o.id);
        m.count -= 1;
        m.bytes -= o.size;
        if m.count == 0 {
            self.idle(m);
        }
    }

    /// Lets a connection error reach the client: closing with unread input can reset the connection and lose it.
    fn linger(&self, m: &mut Mine) {
        if self.sock.shutdown(Shutdown::Write).is_err() {
            self.close();
            return;
        }
        (m.held.at, m.held.end) = (0, 0);
        m.phase = Phase::Linger {
            by: Instant::now() + Duration::from_secs(1),
            left: MAX_FRAME,
        };
    }

    /// Ends the connection once: waiting reads stop and unsent replies are dropped. Any thread may call it; the
    /// loop then gives back what the reading held and lets the connection go.
    pub(crate) fn close(&self) {
        let dropped = {
            let mut shared = self.shared.lock().unwrap();
            if shared.closed {
                return;
            }
            shared.closed = true;
            std::mem::take(&mut shared.queue)
        };
        self.cancel.cancel();
        for o in dropped {
            if o.budget {
                self.unreserve();
            }
        }
        let _ = self.sock.shutdown(Shutdown::Both);
        // Each task of the connection, wherever it waits, is looked at again and finds the connection closed.
        let tasks: Vec<Arc<Task>> = self
            .tasks
            .lock()
            .unwrap()
            .running
            .drain()
            .map(|(_, task)| task)
            .collect();
        for task in tasks {
            self.s.work.push(task);
        }
        self.s.turns.tell(self.id);
    }

    /// Gives back what the reading and the writing held when the connection closed. The loop calls it, once.
    fn ended(&self, m: &mut Mine) {
        if m.ended {
            return;
        }
        m.ended = true;
        match std::mem::replace(&mut m.phase, Phase::Failed) {
            Phase::Pool { place, .. } => self.s.requests.give_up(place),
            Phase::Body { size, .. } => self.s.requests.give(size),
            _ => {}
        }
        if let Some((o, _)) = m.writing.take() {
            if o.budget {
                self.unreserve();
            }
        }
        self.greeted();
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
