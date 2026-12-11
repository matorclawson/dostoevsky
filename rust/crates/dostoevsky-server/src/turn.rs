//! The server's one loop. No Go file is mirrored: Go's runtime has a poller that parks a goroutine until its
//! connection can be read or written, and `wireserver` is written as if each connection had a thread. Here one
//! thread waits, with the system's `poll`, for every connection of the server at once, and gives a connection
//! its turn (`Conn::turn`) when it has something to read or room to write, when another thread has something
//! for it (a reply, bytes of a pool, a close), or when a deadline of it has come. Nothing in a turn waits.

use crate::conn::{Conn, Wants};
use crate::server::Server;
use crate::sock::{wait_for_many, Asked};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the other threads tell the loop: which connections must have a turn. A pair of sockets ends the loop's
/// wait; one byte is in it at most while the loop has not looked.
pub(crate) struct Turns {
    due: Mutex<Vec<u64>>,
    woken: AtomicBool,
    stopped: AtomicBool,
    near: UnixStream,
    far: UnixStream,
}

impl Turns {
    pub(crate) fn new() -> std::io::Result<Turns> {
        let (near, far) = UnixStream::pair()?;
        near.set_nonblocking(true)?;
        far.set_nonblocking(true)?;
        Ok(Turns {
            due: Mutex::new(Vec::new()),
            woken: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            near,
            far,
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
}

/// What the loop knows from one wait to the next. The thread that holds it is the loop.
#[derive(Default)]
struct Round {
    slots: Vec<Slot>,
    place: HashMap<u64, usize>,
    asked: Vec<Asked>,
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
        asked,
        again,
    } = round;
    let now = Instant::now();
    let mut wait = (!again.is_empty()).then_some(Duration::ZERO);
    asked.clear();
    asked.push(Asked::new(turns.far.as_raw_fd(), true, false));
    for slot in slots.iter() {
        asked.push(Asked::new(slot.fd, slot.wants.read, slot.wants.write));
        if let Some(by) = slot.wants.by {
            let left = by.saturating_duration_since(now);
            wait = Some(wait.map_or(left, |wait| wait.min(left)));
        }
    }
    if wait_for_many(asked, wait).is_err() {
        // The system could not wait at all. Nothing is known to be ready; the deadlines still hold.
        std::thread::sleep(Duration::from_millis(50));
    }
    let now = Instant::now();
    let mut due = std::mem::take(again);
    due.append(&mut turns.told(asked[0].has()));
    for (slot, asked) in slots.iter().zip(&asked[1..]) {
        if asked.has() || slot.wants.by.is_some_and(|by| now >= by) {
            due.push(slot.id);
        }
    }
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
                slots[at].wants = wants;
            }
            None => {
                let gone = slots.swap_remove(at);
                place.remove(&id);
                if let Some(moved) = slots.get(at) {
                    place.insert(moved.id, at);
                }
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
