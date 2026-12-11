//! The server's one loop. No Go file is mirrored: Go's runtime has a poller that parks a goroutine until its
//! connection can be read or written, and `wireserver` is written as if each connection had a thread. Here one
//! thread waits for every connection of the server at once, and gives a connection its turn (`Conn::turn`) when
//! it has something to read or room to write, when another thread has something for it (a reply, bytes of a
//! pool, a close), or when a deadline of it has come. Nothing in a turn waits.
//!
//! The system keeps the list of what is waited for (`sock::Many`: `epoll` on Linux, `kqueue` on macOS). The loop
//! tells it only when a connection begins to wait for something else than before, and is told only of those that
//! have something: a wait costs by the connections that have something, not by those the server holds. The
//! deadlines are kept in their order, so the wait's own end is the first of them and is not looked for.

use crate::conn::{Conn, Wants};
use crate::server::Server;
use crate::sock::Many;
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The number under which the loop waits for what the other threads tell it. No connection has it: the server
/// numbers its connections upwards, one by one.
const TOLD: u64 = u64::MAX;

/// What the other threads tell the loop: which connections must have a turn. A pair of sockets ends the loop's
/// wait; one byte is in it at most while the loop has not looked.
pub(crate) struct Turns {
    due: Mutex<Vec<u64>>,
    woken: AtomicBool,
    stopped: AtomicBool,
    near: UnixStream,
    far: UnixStream,
    /// What the loop waits for: `far`, and the socket of every connection that waits for something of it. Only
    /// the thread that is the loop changes it and waits with it.
    many: Many,
}

impl Turns {
    pub(crate) fn new() -> std::io::Result<Turns> {
        let (near, far) = UnixStream::pair()?;
        near.set_nonblocking(true)?;
        far.set_nonblocking(true)?;
        let many = Many::new()?;
        many.ask(far.as_raw_fd(), TOLD, (false, false), (true, false))?;
        Ok(Turns {
            due: Mutex::new(Vec::new()),
            woken: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            near,
            far,
            many,
        })
    }

    /// Has the loop give the connection a turn. It never waits.
    pub(crate) fn tell(&self, id: u64) {
        self.due.lock().unwrap().push(id);
        self.wake();
    }

    fn wake(&self) {
        if !self.woken.swap(true, Ordering::SeqCst) {
            loop {
                match (&self.near).write(&[1]) {
                    Ok(n) if n > 0 => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    // No room: then bytes are there, unread, and the byte is not needed.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    // Not written, and none may be there. The flag goes down again, so that the next one
                    // who tells writes a byte; left up, nobody would be heard until a connection had
                    // something of its own or a deadline came.
                    _ => {
                        self.woken.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
    }

    /// Ends the loop. The server does it when no connection is left.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// Takes what was told. The order is the point of it: the byte is read, then the flag goes down, then the
    /// list is taken. One who tells puts its connection in the list before it looks at the flag; so one that
    /// found the flag up and wrote no byte is in the list taken here, and one that comes after the flag went
    /// down writes a byte, which ends the next wait. With the flag down before the byte was read, a byte
    /// written between the two was read here and the flag stayed up with no byte behind it: nobody was heard
    /// after that until a connection had something of its own.
    fn told(&self, woken: bool) -> Vec<u64> {
        if woken {
            // A read that did not fill its buffer took all there was: nothing more is asked of the system.
            while matches!((&self.far).read(&mut [0u8; 64]), Ok(64)) {}
            self.woken.store(false, Ordering::SeqCst);
        }
        std::mem::take(&mut *self.due.lock().unwrap())
    }
}

/// A connection the loop waits for.
struct Slot {
    id: u64,
    conn: Arc<Conn>,
    fd: RawFd,
    wants: Wants,
    /// What the system has been asked about its socket: something to read, room to write.
    asked: (bool, bool),
}

/// What the loop knows from one wait to the next. The thread that holds it is the loop.
#[derive(Default)]
struct Round {
    slots: Vec<Slot>,
    place: HashMap<u64, usize>,
    /// The instants by which connections must have their turn whatever happens, the earliest first: what
    /// `Wants::by` of each slot holds, and nothing else.
    by: BTreeSet<(Instant, u64)>,
    /// Those the system said have something, after a wait.
    ready: Vec<u64>,
    /// Those that gave way in their last turn.
    again: Vec<u64>,
}

/// Runs the loop until [`Turns::stop`]. Two threads take it in turns: the one that read a write that came
/// alone leaves the loop to the other and applies the write itself (`Sequencer::settle`), so that the write
/// waits for no sleeping thread and the connections wait for no disk.
pub(crate) fn run(s: &Arc<Server>) {
    let round = Mutex::new(Round::default());
    std::thread::scope(|both| {
        // Without the second thread the loop is still whole: it waits for the disk while a kept write is
        // applied, and for nothing else.
        let _ = std::thread::Builder::new()
            .name("dostoevsky-loop".into())
            .spawn_scoped(both, || rounds(s, &round));
        rounds(s, &round);
    });
}

/// Is the loop while it holds `round`, and gives it up to apply a write it kept.
fn rounds(s: &Arc<Server>, round: &Mutex<Round>) {
    let mut mine = round.lock().unwrap();
    while !s.turns.stopped.load(Ordering::SeqCst) {
        one_round(s, &mut mine);
        if let Some(kept) = s.writes.settle() {
            drop(mine);
            s.writes.apply_kept(kept);
            mine = round.lock().unwrap();
        }
    }
}

/// One wait, and the turns that are due after it.
fn one_round(s: &Arc<Server>, round: &mut Round) {
    let turns = &s.turns;
    let Round {
        slots,
        place,
        by,
        ready,
        again,
    } = round;
    let wait = if again.is_empty() {
        by.first()
            .map(|(at, _)| at.saturating_duration_since(Instant::now()))
    } else {
        Some(Duration::ZERO)
    };
    ready.clear();
    if turns.many.wait(ready, wait).is_err() {
        // The system could not wait at all. Nothing is known to be ready; the deadlines still hold.
        std::thread::sleep(Duration::from_millis(50));
    }
    let now = Instant::now();
    let mut due = std::mem::take(again);
    due.append(&mut turns.told(ready.contains(&TOLD)));
    due.extend(ready.iter().filter(|id| **id != TOLD));
    due.extend(by.iter().take_while(|(at, _)| *at <= now).map(|(_, id)| *id));
    due.sort_unstable();
    due.dedup();
    for id in due {
        let at = match place.get(&id) {
            Some(at) => *at,
            None => {
                // A connection that was accepted since, or one that has gone and was told of late.
                let Some(conn) = s.conn(id) else { continue };
                slots.push(Slot {
                    id,
                    fd: conn.descriptor(),
                    conn,
                    wants: Wants::default(),
                    asked: (false, false),
                });
                place.insert(id, slots.len() - 1);
                slots.len() - 1
            }
        };
        // A turn that panics must not end the loop: the connection is closed and let go as one that has
        // ended, and what its reading held of the pools is not given back. In Go a panic in a goroutine ends
        // the process, and the command has it end this one.
        let conn = slots[at].conn.clone();
        let turned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| conn.turn()));
        let turned = turned.unwrap_or_else(|_| {
            conn.close();
            None
        });
        match turned {
            Some(wants) => {
                if wants.again {
                    again.push(id);
                }
                let slot = &mut slots[at];
                if slot.wants.by != wants.by {
                    if let Some(was) = slot.wants.by {
                        by.remove(&(was, id));
                    }
                    if let Some(then) = wants.by {
                        by.insert((then, id));
                    }
                }
                slot.wants = wants;
                // One that waits for nothing of its socket is taken out of the system's list: the system
                // reports the end of any descriptor in it, asked or not, and would report this one without end.
                let asks = (wants.read, wants.write);
                if turns.many.ask(slot.fd, id, slot.asked, asks).is_ok() {
                    slot.asked = asks;
                } else {
                    // The system does not take it: nobody would say when it has something. It is closed, which
                    // tells the loop, and its next turn lets it go.
                    turns.many.forget(slot.fd);
                    slot.asked = (false, false);
                    conn.close();
                }
            }
            None => {
                let gone = slots.swap_remove(at);
                place.remove(&id);
                if let Some(moved) = slots.get(at) {
                    place.insert(moved.id, at);
                }
                if let Some(was) = gone.wants.by {
                    by.remove(&(was, id));
                }
                // Before the socket is let go: another thread may hold the connection a little longer, and
                // while its socket is open the system would go on reporting it.
                turns.many.forget(gone.fd);
                s.left(id);
                drop(gone);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everyone who tells the loop is heard: threads tell while another listens as the loop does, and the
    /// listener gets every one of them without ever waiting long. With the flag lowered before the byte was
    /// read, one who told between the two was read away with it, the flag stayed up, and those after it wrote
    /// no byte: a run of the server's tests waited without end for a reply that was ready, once in three.
    #[test]
    fn everyone_who_tells_is_heard() {
        use crate::sock::{wait_for_many, Asked};
        crate::testing::limit();
        const TELLERS: u64 = 4;
        const EACH: u64 = 50_000;
        let turns = Arc::new(Turns::new().unwrap());
        let tellers: Vec<_> = (0..TELLERS)
            .map(|teller| {
                let turns = turns.clone();
                std::thread::spawn(move || {
                    for n in 0..EACH {
                        turns.tell(teller * EACH + n);
                        if n % 64 == 0 {
                            std::thread::yield_now();
                        }
                    }
                })
            })
            .collect();
        let mut heard = 0;
        while heard < TELLERS * EACH {
            let mut asked = [Asked::new(turns.far.as_raw_fd(), true, false)];
            wait_for_many(&mut asked, Some(Duration::from_secs(10))).unwrap();
            let told = turns.told(asked[0].has());
            assert!(
                asked[0].has() || !told.is_empty(),
                "nobody was heard for ten seconds, after {heard} of {}",
                TELLERS * EACH
            );
            heard += told.len() as u64;
        }
        for teller in tellers {
            teller.join().unwrap();
        }
        assert!(turns.due.lock().unwrap().is_empty());
    }
}
