//! Mirrors `wireserver/server.go`: serves a Dostoevsky node over the native wire protocol, version 1, as
//! specified in `docs/wire-v1.md`. The token grants access to the whole store. Row 11 of the port.
//!
//! Go's server takes a TLS configuration. This one has none yet: it serves loopback and unix listeners only, and
//! refuses any other, as Go's does without TLS.
//!
//! Go has goroutines where this has a fixed number of threads, whatever the connections: one loop that waits
//! for every connection (`turn`; two threads take it in turns, and the one that is not the loop applies a write
//! that came alone), one that applies the writes that come together (`sequencer`), one that looks after the
//! reads that wait and a few that run reads (`reads`), with TLS one that agrees the sessions (`agree`), and the
//! caller's own for each listener.

use crate::agree::Agree;
use crate::conn::Conn;
use crate::pool::Pool;
use crate::reads::{Work, READERS};
use crate::sequencer::Sequencer;
use crate::sock::{Accepted, Listener, Sock};
use crate::tls::Tls;
use crate::turn::Turns;
use dostoevsky_core::errors::Result as StoreResult;
use dostoevsky_core::node::{Context, Node, Partition, Record};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_wire::wire;
use std::any::Any;
use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The largest frame, header included.
pub const MAX_FRAME: usize = wire::MAX_BODY + wire::HEADER_SIZE;

/// What the server needs from a node. `Arc<Node>` implements it.
pub trait Store: dostoevsky_core::stream::Store + Send + Sync + 'static {
    fn publish_batch(&self, ctx: &Context, items: &[Publication]) -> StoreResult<Vec<Record>>;
    /// Whether a read of the offset would find the end of the log now, or why the partition cannot be read
    /// here. It is what Go's `Await` waits on, asked once: the server does not wait in the store.
    fn at_end(&self, p: &Partition, offset: i64) -> StoreResult<bool>;
    /// Has `tell` called after every change that could end such a wait, for as long as what is returned lives.
    /// `tell` may be called with locks of the store held: it does not call the store and does not wait.
    fn on_change(&self, tell: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Any + Send + Sync>;
}

impl Store for Arc<Node> {
    fn publish_batch(&self, ctx: &Context, items: &[Publication]) -> StoreResult<Vec<Record>> {
        Node::publish_batch(self, ctx, items)
    }
    fn at_end(&self, p: &Partition, offset: i64) -> StoreResult<bool> {
        Node::at_end(self, p, offset)
    }
    fn on_change(&self, tell: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Any + Send + Sync> {
        Box::new(Node::on_change(self, tell))
    }
}

/// Why the server did not start, or stopped serving.
#[derive(Debug)]
pub enum Error {
    /// The configuration is refused, with Go's words.
    Config(&'static str),
    /// What `serve` returns after `close`. Go's `ErrServerClosed`.
    Closed,
    /// The listener's address does not stay on this machine.
    Plaintext,
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Config(why) => f.write_str(why),
            Error::Closed => f.write_str("wireserver: closed"),
            Error::Plaintext => {
                f.write_str("wireserver: refusing to serve the whole-store token in plaintext off this machine")
            }
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Sets the token and the limits. A zero limit means its default.
#[derive(Debug, Clone, Default)]
pub struct Config {
    pub token: Vec<u8>,

    /// 1024
    pub max_connections: usize,
    /// 64
    pub max_unauthenticated: usize,
    /// Requests a connection may have unanswered, 256.
    pub window: usize,
    /// Request bytes a connection may have unanswered, 4 MiB.
    pub window_bytes: usize,
    /// Request bytes held by the whole server, 16 MiB.
    pub request_pool: usize,
    /// Reply bytes held by the whole server, 16 MiB.
    pub reply_pool: usize,
    /// Reply pool bytes one connection may hold, 2 maximum frames.
    pub connection_replies: usize,
    /// Concurrent read and position tasks across connections, 4608.
    pub max_read_tasks: usize,
    /// Reads waiting for a record, whole server, 4096.
    pub max_waits: usize,

    /// Accept to WELCOME written, 5 s.
    pub auth_timeout: Duration,
    /// First header byte to last body byte, 40 s.
    pub frame_timeout: Duration,
    /// Reply ready to last byte written, 45 s.
    pub reply_timeout: Duration,
    /// Nothing unanswered to the next frame, 60 s.
    pub idle_timeout: Duration,

    /// When set, required of every connection. Without it `serve` accepts only listeners whose address stays
    /// on this machine. Go's `TLS`.
    pub tls: Option<Tls>,
}

fn fill<T: Default + PartialEq>(v: &mut T, default: T) {
    if *v == T::default() {
        *v = default;
    }
}

impl Config {
    /// Go's `complete`. A count or a time cannot be negative here, so Go's refusal of a negative time-out has
    /// nothing to refuse, and its refusal of a limit below one is left for a limit Go's default did not fill.
    fn complete(&mut self) -> Result<(), Error> {
        fill(&mut self.max_connections, 1024);
        fill(&mut self.max_unauthenticated, 64);
        fill(&mut self.window, 256);
        fill(&mut self.window_bytes, 4 << 20);
        fill(&mut self.request_pool, 16 << 20);
        fill(&mut self.reply_pool, 16 << 20);
        fill(&mut self.connection_replies, 2 * MAX_FRAME);
        fill(&mut self.max_waits, 4096);
        fill(&mut self.max_read_tasks, 4608);
        fill(&mut self.auth_timeout, Duration::from_secs(5));
        fill(&mut self.frame_timeout, Duration::from_secs(40));
        fill(&mut self.reply_timeout, Duration::from_secs(45));
        fill(&mut self.idle_timeout, Duration::from_secs(60));
        if self.token.len() < wire::MIN_TOKEN || self.token.len() > wire::MAX_TOKEN {
            return Err(Error::Config("wireserver: the token must be 16 to 4096 bytes"));
        }
        if self.window > (1 << 16) - 1 {
            return Err(Error::Config("wireserver: window must be 1 to 65535"));
        }
        if self.window_bytes < MAX_FRAME || self.window_bytes as u64 > (1 << 32) - 1 {
            return Err(Error::Config(
                "wireserver: window bytes must hold a maximum frame and fit 32 bits",
            ));
        }
        if self.request_pool < MAX_FRAME || self.reply_pool < MAX_FRAME || self.connection_replies < MAX_FRAME {
            return Err(Error::Config("wireserver: each pool must hold a maximum frame"));
        }
        Ok(())
    }
}

/// Slots that are taken without waiting. Go's buffered channel of empty values.
#[derive(Debug)]
pub(crate) struct Slots {
    free: AtomicUsize,
}

impl Slots {
    fn new(n: usize) -> Slots {
        Slots {
            free: AtomicUsize::new(n),
        }
    }

    pub(crate) fn try_take(&self) -> bool {
        self.free
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |free| free.checked_sub(1))
            .is_ok()
    }

    pub(crate) fn give(&self) {
        self.free.fetch_add(1, Ordering::SeqCst);
    }
}

/// Go's `sync.WaitGroup`.
#[derive(Debug, Default)]
pub(crate) struct WaitGroup {
    running: Mutex<usize>,
    none: Condvar,
}

impl WaitGroup {
    pub(crate) fn add(&self) {
        *self.running.lock().unwrap() += 1;
    }

    pub(crate) fn done(&self) {
        let mut running = self.running.lock().unwrap();
        *running -= 1;
        if *running == 0 {
            self.none.notify_all();
        }
    }

    fn wait(&self) {
        let mut running = self.running.lock().unwrap();
        while *running > 0 {
            running = self.none.wait(running).unwrap();
        }
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    /// One for each `serve` that runs: dropping it ends that `serve`.
    listeners: Vec<UnixStream>,
    /// The connections, from their acceptance until the loop has let them go.
    conns: HashMap<u64, Arc<Conn>>,
    next: u64,
    unauth: usize,
}

/// Serves one [`Store`].
pub struct Server {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) cfg: Config,
    pub(crate) requests: Pool,
    pub(crate) replies: Pool,
    pub(crate) writes: Sequencer,
    pub(crate) read_tasks: Slots,
    /// One slot for each waiting read.
    pub(crate) waits: Slots,
    /// Connections and their requests.
    pub(crate) wg: WaitGroup,
    /// What the loop is told.
    pub(crate) turns: Arc<Turns>,
    /// With TLS: where the sessions are agreed, before the loop sees their connections.
    agree: Option<Arc<Agree>>,
    /// The read and position tasks.
    pub(crate) work: Arc<Work>,
    state: Mutex<State>,
    /// The loop and the threads of the tasks, until the close has waited for them.
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Keeps the store telling of its changes.
    telling: Mutex<Option<Box<dyn Any + Send + Sync>>>,
}

impl Server {
    /// Checks the configuration and starts the writer. Call `close` before closing the store.
    pub fn new(store: Arc<dyn Store>, mut c: Config) -> Result<Arc<Server>, Error> {
        c.complete()?;
        let turns = Arc::new(Turns::new().map_err(Error::Io)?);
        let agree = match &c.tls {
            Some(_) => Some(Arc::new(Agree::new().map_err(Error::Io)?)),
            None => None,
        };
        let s = Arc::new(Server {
            writes: Sequencer::start(store.clone()).map_err(Error::Io)?,
            store,
            requests: Pool::new(c.request_pool),
            replies: Pool::new(c.reply_pool),
            read_tasks: Slots::new(c.max_read_tasks),
            waits: Slots::new(c.max_waits),
            wg: WaitGroup::default(),
            turns,
            agree,
            work: Arc::new(Work::default()),
            state: Mutex::new(State::default()),
            threads: Mutex::new(Vec::new()),
            telling: Mutex::new(None),
            cfg: c,
        });
        if let Err(e) = s.start() {
            // The system has no thread to give. Those that were started are ended.
            s.close();
            return Err(Error::Io(e));
        }
        Ok(s)
    }

    /// Starts the loop and the threads of the tasks, and has the store tell of its changes.
    fn start(self: &Arc<Server>) -> std::io::Result<()> {
        let start = |name: &str, run: fn(&Arc<Server>)| -> std::io::Result<()> {
            let s = self.clone();
            let thread = std::thread::Builder::new().name(name.into()).spawn(move || run(&s))?;
            self.threads.lock().unwrap().push(thread);
            Ok(())
        };
        start("dostoevsky-loop", crate::turn::run)?;
        if self.agree.is_some() {
            start("dostoevsky-agree", |s| {
                if let Some(agree) = &s.agree {
                    agree.run(&s.turns);
                }
            })?;
        }
        start("dostoevsky-waits", crate::reads::wait)?;
        for _ in 0..READERS {
            start("dostoevsky-read", crate::reads::work)?;
        }
        let work = self.work.clone();
        let telling = self.store.on_change(Arc::new(move || work.changed()));
        *self.telling.lock().unwrap() = Some(telling);
        Ok(())
    }

    /// Accepts connections until `close`, and says why it stopped. A listener whose address does not stay on
    /// this machine is refused.
    pub fn serve(self: &Arc<Server>, ln: Listener) -> Error {
        match ln.bound() {
            Ok(bound) if self.cfg.tls.is_some() || bound.stays_here() => {}
            Ok(_) => return Error::Plaintext,
            Err(e) => return Error::Io(e),
        }
        if let Err(e) = ln.prepare() {
            return Error::Io(e);
        }
        let (stop, stopper) = match UnixStream::pair() {
            Ok(pair) => pair,
            Err(e) => return Error::Io(e),
        };
        {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Error::Closed;
            }
            state.listeners.push(stopper);
        }
        loop {
            match ln.accept_or(&stop) {
                Ok(Accepted::Stopped) => return Error::Closed,
                Ok(Accepted::Sock(raw)) => self.accept(raw),
                Err(e) => {
                    if self.state.lock().unwrap().closed {
                        return Error::Closed;
                    }
                    // Too many open files here or in the system, or a connection that went before it was
                    // taken: Go's EMFILE, ENFILE and ECONNABORTED.
                    let passing =
                        matches!(e.raw_os_error(), Some(23 | 24)) || e.kind() == std::io::ErrorKind::ConnectionAborted;
                    if !passing {
                        return Error::Io(e);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    /// Takes a slot for a new connection and has the loop serve it, or closes it at once.
    pub(crate) fn accept(self: &Arc<Server>, raw: Sock) {
        // Go's `tls.Server`: nothing is read or written until the connection is first read.
        let raw = match &self.cfg.tls {
            Some(tls) => match tls.over(raw) {
                Ok(secure) => secure,
                Err(_) => return,
            },
            None => raw,
        };
        if raw.set_nonblocking().is_err() {
            return;
        }
        let by = Instant::now() + self.cfg.auth_timeout;
        let (id, conn) = {
            let mut state = self.state.lock().unwrap();
            if state.closed
                || state.conns.len() >= self.cfg.max_connections
                || state.unauth >= self.cfg.max_unauthenticated
            {
                return;
            }
            let id = state.next;
            state.next += 1;
            let conn = Conn::new(self.clone(), id, raw, by);
            state.conns.insert(id, conn.clone());
            state.unauth += 1;
            self.wg.add();
            (id, conn)
        };
        match &self.agree {
            // The session is agreed beside the loop, which is told of the connection when it is: the
            // arithmetic of an agreement is not done between the turns of the other connections.
            Some(agree) => agree.give(id, conn, by),
            None => self.turns.tell(id),
        }
    }

    /// Whether sessions are agreed beside the loop: only a server with TLS has the thread for it.
    #[cfg(test)]
    pub(crate) fn agrees_beside(&self) -> bool {
        self.agree.is_some()
    }

    /// The connection of that number, while the server has it.
    pub(crate) fn conn(&self, id: u64) -> Option<Arc<Conn>> {
        self.state.lock().unwrap().conns.get(&id).cloned()
    }

    /// A connection has authenticated, or has ended before it did.
    pub(crate) fn greeted(&self) {
        self.state.lock().unwrap().unauth -= 1;
    }

    /// The loop has let a connection go: it is taken out of the server's books.
    pub(crate) fn left(&self, id: u64) {
        let gone = self.state.lock().unwrap().conns.remove(&id);
        drop(gone);
        self.wg.done();
    }

    /// Stops accepting, closes every connection and waits. Writes already admitted run to completion.
    pub fn close(&self) {
        let running: Vec<Arc<Conn>> = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                Vec::new()
            } else {
                state.closed = true;
                state.listeners.clear();
                // Go closes the accepted connection and not the session over it: nothing is written.
                for conn in state.conns.values() {
                    conn.cut();
                }
                state.conns.values().cloned().collect()
            }
        };
        for conn in running {
            conn.close();
        }
        // The loop lets each connection go, and each task of a connection ends.
        self.wg.wait();
        self.writes.close();
        // Nothing is left for the threads to do. A write that ended above may have told the loop or a task
        // of a connection that is gone; that is told to nobody.
        drop(self.telling.lock().unwrap().take());
        self.turns.stop();
        if let Some(agree) = &self.agree {
            agree.stop();
        }
        self.work.stop();
        let threads = std::mem::take(&mut *self.threads.lock().unwrap());
        for thread in threads {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &[u8] = b"0123456789abcdef0123456789abcdef";

    /// Go's `TestConfigurationConstraints`, for what can be written down here: a count cannot be negative.
    #[test]
    fn configuration_constraints() {
        crate::testing::limit();
        let base = || Config {
            token: TOKEN.to_vec(),
            ..Default::default()
        };
        let mut defaults = base();
        defaults.complete().unwrap();
        assert_eq!(defaults.connection_replies, 2 * MAX_FRAME);
        assert_eq!(
            (defaults.window, defaults.max_read_tasks, defaults.max_waits),
            (256, 4608, 4096)
        );
        assert_eq!(defaults.idle_timeout, Duration::from_secs(60));
        type Set = fn(&mut Config);
        let refused: [(&str, Set); 8] = [
            ("token", |c| c.token = b"short".to_vec()),
            ("token", |c| c.token = vec![b'x'; wire::MAX_TOKEN + 1]),
            ("window must", |c| c.window = 1 << 16),
            ("window bytes", |c| c.window_bytes = MAX_FRAME - 1),
            ("window bytes", |c| c.window_bytes = 1 << 32),
            ("each pool", |c| c.request_pool = MAX_FRAME - 1),
            ("each pool", |c| c.reply_pool = MAX_FRAME - 1),
            ("each pool", |c| c.connection_replies = MAX_FRAME - 1),
        ];
        for (word, set) in refused {
            let mut c = base();
            set(&mut c);
            let said = c.complete().unwrap_err().to_string();
            assert!(said.contains(word), "{said}");
        }
    }

    #[test]
    fn slots_are_taken_without_waiting_and_a_group_waits_for_all() {
        crate::testing::limit();
        let slots = Slots::new(2);
        assert!(slots.try_take() && slots.try_take() && !slots.try_take());
        slots.give();
        assert!(slots.try_take());
        let wg = Arc::new(WaitGroup::default());
        wg.add();
        let other = wg.clone();
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.done();
        });
        wg.wait();
        ends.join().unwrap();
    }
}
