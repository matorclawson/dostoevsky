//! Where a TLS session is agreed. No Go file is mirrored: Go's `tls.Server` agrees the session in the first read
//! of the connection's own goroutine, and the runtime gives that goroutine a processor of its own.
//!
//! The server's loop (`turn`) serves every connection on one thread, and the agreement of a session is
//! arithmetic, about 0.6 ms of a processor: done in a turn of the loop, every connection waited that long for
//! each new one. So a connection over TLS is not shown to the loop until its session is agreed. Until then it is
//! this thread's: it waits for all the connections that are not agreed yet at once, for none of them alone, and
//! gives each the bytes that came for it. A client that says nothing costs a place in that wait until the
//! instant it must have authenticated by, and no thread.
//!
//! The server's books are not touched here. A connection is booked when it is accepted and let go by the loop;
//! one whose session fails, or is not agreed in time, is closed (`Conn::close`), which tells the loop. Nothing
//! else tells the loop of a connection that is not agreed, and once the loop has been told that one is, this
//! thread does not touch it again: so a turn of the loop and a look of this thread never use a session at once.

use crate::conn::Conn;
use crate::sock::{wait_for_many, Asked};
use crate::tls::Agreeing;
use crate::turn::Turns;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A connection whose session is not agreed yet.
struct Waiting {
    id: u64,
    conn: Arc<Conn>,
    /// The instant the client must have authenticated by: the session must be agreed before it.
    by: Instant,
    /// The session has something for the client that the connection had no room for.
    write: bool,
}

/// What the acceptor gives the agreement thread, and what ends its wait.
pub(crate) struct Agree {
    new: Mutex<Vec<Waiting>>,
    stopped: AtomicBool,
    near: UnixStream,
    far: UnixStream,
}

impl Agree {
    pub(crate) fn new() -> std::io::Result<Agree> {
        let (near, far) = UnixStream::pair()?;
        near.set_nonblocking(true)?;
        far.set_nonblocking(true)?;
        Ok(Agree {
            new: Mutex::new(Vec::new()),
            stopped: AtomicBool::new(false),
            near,
            far,
        })
    }

    /// Takes a connection that was just accepted. It never waits.
    pub(crate) fn give(&self, id: u64, conn: Arc<Conn>, by: Instant) {
        self.new.lock().unwrap().push(Waiting {
            id,
            conn,
            by,
            write: false,
        });
        self.wake();
    }

    /// Ends the thread. The server does it when no connection is left.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake();
    }

    fn wake(&self) {
        loop {
            match (&self.near).write(&[1]) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // Written; or no room, and then bytes are there unread and the wait ends by them; or the
                // other end is gone with its thread.
                _ => return,
            }
        }
    }

    /// One look at a connection that has bytes or room, or is new. True when it is still this thread's.
    ///
    /// A panic in the session's code must not end this thread, or every connection after it would be booked
    /// and never agreed: the connection is cut and closed, as the loop closes one whose turn panicked. The
    /// session's locks may be poisoned then and the closing panic in its turn; it has marked the connection
    /// closed before it touches the session, so the loop is told here and lets the connection go.
    fn look(w: &mut Waiting, turns: &Turns) -> bool {
        let conn = &w.conn;
        let looked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| conn.agree_now()));
        let Ok(looked) = looked else {
            conn.cut();
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| conn.close())).is_err() {
                turns.tell(w.id);
            }
            return false;
        };
        match looked {
            Agreeing::Agreed => {
                // The loop's from here: it reads what the session holds, a HELLO that came with the last of
                // the agreement too, as it reads a connection that was just accepted.
                turns.tell(w.id);
                false
            }
            Agreeing::Waits { write } => {
                w.write = write;
                true
            }
            Agreeing::Over => {
                w.conn.close();
                false
            }
        }
    }

    /// Runs until [`Agree::stop`].
    pub(crate) fn run(&self, turns: &Turns) {
        let mut waiting: Vec<Waiting> = Vec::new();
        let mut asked: Vec<Asked> = Vec::new();
        while !self.stopped.load(Ordering::SeqCst) {
            let now = Instant::now();
            let mut wait = None;
            asked.clear();
            asked.push(Asked::new(self.far.as_raw_fd(), true, false));
            for w in &waiting {
                asked.push(Asked::new(w.conn.descriptor(), true, w.write));
                let left = w.by.saturating_duration_since(now);
                wait = Some(wait.map_or(left, |wait: Duration| wait.min(left)));
            }
            if wait_for_many(&mut asked, wait).is_err() {
                // The system could not wait at all. Nothing is known to be ready; the deadlines still hold.
                std::thread::sleep(Duration::from_millis(50));
            }
            if asked[0].has() {
                // A read that did not fill its buffer took all there was.
                while matches!((&self.far).read(&mut [0u8; 64]), Ok(64)) {}
            }
            let now = Instant::now();
            let mut at = 0;
            waiting.retain_mut(|w| {
                at += 1;
                if w.conn.closed() {
                    // The server closed it, and told the loop.
                    return false;
                }
                if now >= w.by {
                    // Go's server closes a connection that has not authenticated in time without a word.
                    w.conn.close();
                    return false;
                }
                !asked[at].has() || Agree::look(w, turns)
            });
            // Taken after the byte was read: one given since then wrote a byte of its own.
            let new = std::mem::take(&mut *self.new.lock().unwrap());
            for mut w in new {
                // What the client sent first may be there already.
                if !w.conn.closed() && Agree::look(&mut w, turns) {
                    waiting.push(w);
                }
            }
        }
    }
}
