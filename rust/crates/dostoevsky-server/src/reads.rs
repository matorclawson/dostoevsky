//! The read and position requests of every connection, and the reads that wait for a record. No Go file is
//! mirrored: Go has a goroutine for each such request (`conn.go`, `serveRead` and `servePosition`), which waits
//! in the store, then for a maximum frame of the connection's share of the reply pool and of the server's, and
//! then reads. Here such a request is a [`Task`] that remembers where it stands. A few threads, whose number
//! does not depend on the connections, run the tasks that can go on; a task that has to wait is put down and
//! taken up again when it is told: by a pool that has taken its bytes, by the one thread that looks after all
//! waiting reads, or by its connection when that closes.
//!
//! A waiting read does not sleep in the store. The store tells of every change (`Store::on_change`), and after
//! a change the waiting thread asks it, for each partition somebody waits on, whether the lowest offset waited
//! for is there (`Store::at_end`); a higher one cannot be there before a lower one. So a change costs one
//! question for each such partition and one more for each read it ends, not a woken thread for each read.

use crate::conn::{Conn, Request};
use crate::done::Signal;
use crate::pool::{Tell, Waiting as Place};
use crate::sequencer::partition;
use crate::server::{Server, MAX_FRAME};
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::node::Partition;
use dostoevsky_wire::wire::{Reply, Type};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The threads that run the tasks. A task holds one only while it asks the store or reads from it.
pub(crate) const READERS: usize = 4;

/// One read or position request, from its admission to its reply.
pub(crate) struct Task {
    c: Arc<Conn>,
    r: Request,
    /// Its number among its connection's tasks.
    number: u64,
    mind: Mutex<Mind>,
}

struct Mind {
    at: At,
    /// A read that should have waited found no wait free.
    full: bool,
}

/// Where a task stands.
enum At {
    New,
    /// It waits for its record, under this number among those that wait, and holds one of the server's waits.
    Asleep(u64),
    /// It holds nothing of the reply pools yet.
    Unreserved,
    /// It waits for a maximum frame of its connection's share.
    Share(Place),
    /// It holds that.
    Shared,
    /// It waits for a maximum frame of the server's pool as well.
    Whole(Place),
    /// It holds both.
    Reserved,
    Over,
}

/// How a wait ended.
enum Outcome {
    /// A read of the offset no longer finds the end of the log.
    There,
    /// The time the client gave has passed.
    Late,
    Failed(Error),
}

impl Task {
    pub(crate) fn new(c: Arc<Conn>, r: Request, number: u64) -> Arc<Task> {
        Arc::new(Task {
            c,
            r,
            number,
            mind: Mutex::new(Mind {
                at: At::New,
                full: false,
            }),
        })
    }

    /// What a pool calls to have the task taken up again.
    fn telling(self: &Arc<Task>) -> Tell {
        let (work, task) = (self.c.server().work.clone(), Arc::downgrade(self));
        Arc::new(move || {
            if let Some(task) = task.upgrade() {
                work.push(task);
            }
        })
    }

    /// Goes on from where the task stands until it has to wait or has ended. One who is told for nothing finds
    /// the task where it was and leaves it there.
    fn go(self: &Arc<Task>) {
        let s = self.c.server();
        let mut mind = self.mind.lock().unwrap();
        loop {
            if self.c.closed() {
                self.leave(&mut mind);
                return;
            }
            match std::mem::replace(&mut mind.at, At::Over) {
                At::Over => return,
                At::New => {
                    if self.r.typ != Type::READ || self.r.wait_ms == 0 {
                        mind.at = At::Unreserved;
                    } else if !s.waits.try_take() {
                        // No slot to wait in: a record that is already there is still served.
                        (mind.at, mind.full) = (At::Unreserved, true);
                    } else {
                        // Wait without holding any reply budget.
                        let (p, offset) = (partition(&self.r), self.r.offset as i64);
                        match s.store.at_end(&p, offset) {
                            Ok(false) => {
                                s.waits.give();
                                mind.at = At::Unreserved;
                            }
                            Ok(true) => {
                                let by = Instant::now() + Duration::from_millis(u64::from(self.r.wait_ms));
                                // The waiting thread cannot end this wait before the task says that it waits:
                                // it needs the task's mind for that, which is held here.
                                mind.at = At::Asleep(s.work.sleep(self.clone(), p, offset, by));
                                return;
                            }
                            Err(e) => {
                                s.waits.give();
                                self.c.refuse(&self.r, &e);
                                self.finish();
                                return;
                            }
                        }
                    }
                }
                At::Asleep(number) => {
                    mind.at = At::Asleep(number);
                    return;
                }
                At::Unreserved => match self.c.share().take_or_wait(MAX_FRAME, || self.telling()) {
                    None => mind.at = At::Shared,
                    Some(place) => {
                        mind.at = At::Share(place);
                        return;
                    }
                },
                At::Share(place) => {
                    if !self.c.share().granted(&place) {
                        mind.at = At::Share(place);
                        return;
                    }
                    mind.at = At::Shared;
                }
                At::Shared => match s.replies.take_or_wait(MAX_FRAME, || self.telling()) {
                    None => mind.at = At::Reserved,
                    Some(place) => {
                        mind.at = At::Whole(place);
                        return;
                    }
                },
                At::Whole(place) => {
                    if !s.replies.granted(&place) {
                        mind.at = At::Whole(place);
                        return;
                    }
                    mind.at = At::Reserved;
                }
                At::Reserved => {
                    // The task is over for anyone who is told of it from here on; the store is asked without
                    // the task's mind held, so that nobody waits behind a read of the disk to learn that.
                    let full = mind.full;
                    drop(mind);
                    let _ending = Ending(self);
                    if self.r.typ == Type::READ {
                        self.read(full);
                    } else {
                        self.position();
                    }
                    return;
                }
            }
        }
    }

    /// Ends the task of a connection that has closed: what it holds goes back, and nothing is answered.
    fn leave(&self, mind: &mut Mind) {
        let s = self.c.server();
        match std::mem::replace(&mut mind.at, At::Over) {
            At::Over => return,
            At::New | At::Unreserved => {}
            At::Asleep(number) => {
                s.work.forget(number);
                s.waits.give();
            }
            At::Share(place) => self.c.share().give_up(place),
            At::Shared => self.c.share().give(MAX_FRAME),
            At::Whole(place) => {
                s.replies.give_up(place);
                self.c.share().give(MAX_FRAME);
            }
            At::Reserved => self.c.unreserve(),
        }
        self.finish();
    }

    /// The waiting thread says how the wait under `number` ended. A task that left the wait by itself
    /// meanwhile, its connection having closed, has given the wait back already.
    fn waited(self: &Arc<Task>, number: u64, outcome: Outcome) {
        let s = self.c.server();
        let mut mind = self.mind.lock().unwrap();
        if !matches!(mind.at, At::Asleep(own) if own == number) {
            return;
        }
        s.waits.give();
        match outcome {
            Outcome::There => {
                mind.at = At::Unreserved;
                drop(mind);
                s.work.push(self.clone());
            }
            Outcome::Late => {
                mind.at = At::Over;
                let empty = Reply {
                    typ: Type::READ_OK,
                    request_id: self.r.request_id,
                    ..Default::default()
                };
                self.c.answer(&empty, self.r.size, false);
                self.finish();
            }
            Outcome::Failed(e) => {
                mind.at = At::Over;
                self.c.refuse(&self.r, &e);
                self.finish();
            }
        }
    }

    /// Gives back the task's slot and its place among what a close of the server waits for.
    fn finish(&self) {
        let s = self.c.server();
        self.c.forget(self.number);
        s.read_tasks.give();
        s.wg.done();
    }

    /// Reads the record and answers. The task holds a maximum frame of both reply pools.
    fn read(&self, full: bool) {
        let (c, r) = (&self.c, &self.r);
        let empty = Reply {
            typ: Type::READ_OK,
            request_id: r.request_id,
            ..Default::default()
        };
        let rec = match c
            .server()
            .store
            .read(c.context(), &partition(r), r.offset as i64, false)
        {
            Ok(rec) => rec,
            Err(e) => {
                c.unreserve();
                if e.is(Kind::Empty) && full {
                    c.refuse(r, &dostoevsky_core::node::limit());
                } else if e.is(Kind::Empty) {
                    c.answer(&empty, r.size, false);
                } else {
                    c.refuse(r, &e);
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
        c.answer(&reply, r.size, true);
    }

    fn position(&self) {
        let (c, r) = (&self.c, &self.r);
        let pos = match c.server().store.position(c.context(), &partition(r), &r.group) {
            Ok(pos) => pos,
            Err(e) => {
                c.unreserve();
                c.refuse(r, &e);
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
        c.answer(&reply, r.size, true);
    }
}

/// Ends a task that holds both reserves and asks the store, however the store's call ends. A store that
/// panics has answered nothing: the two frames the task held go back, its connection is closed, and the task
/// gives back its slot and its place among what a close waits for, so that a close of the server returns.
struct Ending<'a>(&'a Task);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.c.unreserve();
            self.0.c.close();
        }
        self.0.finish();
    }
}

#[derive(Default)]
struct Jobs {
    tasks: VecDeque<Arc<Task>>,
    stop: bool,
}

/// A read that waits.
struct Sleeper {
    task: Arc<Task>,
    p: Partition,
    offset: i64,
    by: Instant,
}

/// The reads that wait, each under a number of its own, by their deadlines and by what they wait for.
#[derive(Default)]
struct Asleep {
    next: u64,
    of: HashMap<u64, Sleeper>,
    by_time: BTreeSet<(Instant, u64)>,
    by_partition: HashMap<Partition, BTreeSet<(i64, u64)>>,
    /// The partitions of those that came since the waiting thread last looked.
    new: Vec<Partition>,
}

impl Asleep {
    fn take(&mut self, number: u64) -> Option<Sleeper> {
        let sleeper = self.of.remove(&number)?;
        self.by_time.remove(&(sleeper.by, number));
        if let Some(waiting) = self.by_partition.get_mut(&sleeper.p) {
            waiting.remove(&(sleeper.offset, number));
            if waiting.is_empty() {
                self.by_partition.remove(&sleeper.p);
            }
        }
        Some(sleeper)
    }

    /// The lowest offset anybody waits for in the partition.
    fn lowest(&self, p: &Partition) -> Option<i64> {
        self.by_partition
            .get(p)
            .and_then(|waiting| waiting.first())
            .map(|(offset, _)| *offset)
    }

    /// Takes out those that wait in the partition for `offset` or a lower one.
    fn take_to(&mut self, p: &Partition, offset: i64) -> Vec<(u64, Sleeper)> {
        let numbers: Vec<u64> = self.by_partition.get(p).map_or_else(Vec::new, |waiting| {
            waiting
                .range(..=(offset, u64::MAX))
                .map(|(_, number)| *number)
                .collect()
        });
        numbers
            .into_iter()
            .filter_map(|number| self.take(number).map(|sleeper| (number, sleeper)))
            .collect()
    }
}

/// The tasks that can go on, and the reads that wait.
#[derive(Default)]
pub(crate) struct Work {
    jobs: Mutex<Jobs>,
    more: Condvar,
    asleep: Mutex<Asleep>,
    /// How many wait, for one who must not take the lock above.
    sleepers: AtomicUsize,
    /// The store has changed since the waiting thread last asked it.
    changed: AtomicBool,
    stopped: AtomicBool,
    /// Wakes the waiting thread.
    look: Signal,
}

impl Work {
    /// Has one of the threads take the task up. It never waits.
    pub(crate) fn push(&self, task: Arc<Task>) {
        self.jobs.lock().unwrap().tasks.push_back(task);
        self.more.notify_one();
    }

    fn next(&self) -> Option<Arc<Task>> {
        let mut jobs = self.jobs.lock().unwrap();
        loop {
            if let Some(task) = jobs.tasks.pop_front() {
                return Some(task);
            }
            if jobs.stop {
                return None;
            }
            jobs = self.more.wait(jobs).unwrap();
        }
    }

    /// Puts a read among those that wait, until `by` at the latest, and says under which number. The waiting
    /// thread asks the store about its partition next, whatever it has been told of: a change that came after
    /// the task asked and before this is not missed.
    fn sleep(&self, task: Arc<Task>, p: Partition, offset: i64, by: Instant) -> u64 {
        let number = {
            let mut asleep = self.asleep.lock().unwrap();
            asleep.next += 1;
            let number = asleep.next;
            asleep.by_time.insert((by, number));
            asleep
                .by_partition
                .entry(p.clone())
                .or_default()
                .insert((offset, number));
            asleep.new.push(p.clone());
            asleep.of.insert(number, Sleeper { task, p, offset, by });
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            number
        };
        self.look.poke();
        number
    }

    /// Takes a read out of those that wait, if it is still among them.
    fn forget(&self, number: u64) {
        let mut asleep = self.asleep.lock().unwrap();
        if asleep.take(number).is_some() {
            self.sleepers.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// The store has changed. It is called by the thread that changed it, with the store's locks held, and
    /// does nothing when nobody waits: one that comes to wait a moment later asks the store itself.
    pub(crate) fn changed(&self) {
        if self.sleepers.load(Ordering::SeqCst) > 0 {
            self.changed.store(true, Ordering::SeqCst);
            self.look.poke();
        }
    }

    /// Ends the threads. The server does it when no task is left.
    pub(crate) fn stop(&self) {
        self.jobs.lock().unwrap().stop = true;
        self.more.notify_all();
        self.stopped.store(true, Ordering::SeqCst);
        self.look.poke();
    }
}

/// Runs tasks until [`Work::stop`]. Each of the [`READERS`] threads runs it.
pub(crate) fn work(s: &Arc<Server>) {
    while let Some(task) = s.work.next() {
        // A store that panics under a task must not take this thread with it: there are [`READERS`] of them
        // and no more are started. The task has ended by then (`Ending`). In Go a panic in a goroutine ends
        // the process, and the command has it end this one too; a caller of the library keeps its server.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.go()));
    }
}

/// Looks after the reads that wait, until [`Work::stop`]: ends those whose record has come, whose partition the
/// store refuses, or whose time has passed. One thread runs it. It sleeps until a read comes to wait, the store
/// changes while one waits, or the earliest deadline.
pub(crate) fn wait(s: &Arc<Server>) {
    let work = &s.work;
    loop {
        let earliest = work.asleep.lock().unwrap().by_time.first().map(|(by, _)| *by);
        work.look.wait(earliest);
        if work.stopped.load(Ordering::SeqCst) {
            return;
        }
        let everywhere = work.changed.swap(false, Ordering::SeqCst);
        let partitions: Vec<Partition> = {
            let mut asleep = work.asleep.lock().unwrap();
            let mut new = std::mem::take(&mut asleep.new);
            if everywhere {
                asleep.by_partition.keys().cloned().collect()
            } else {
                new.sort_unstable();
                new.dedup();
                new
            }
        };
        let mut ended: Vec<(u64, Sleeper, Outcome)> = Vec::new();
        for p in partitions {
            // The store is asked with no lock of this thread held: the one that changes it calls
            // `Work::changed` with its own locks held.
            loop {
                let lowest = work.asleep.lock().unwrap().lowest(&p);
                let Some(offset) = lowest else { break };
                let (to, outcome) = match s.store.at_end(&p, offset) {
                    Ok(true) => break,
                    Ok(false) => (offset, None),
                    // What the store refuses, it refuses for the partition.
                    Err(e) => (i64::MAX, Some(e)),
                };
                let taken = work.asleep.lock().unwrap().take_to(&p, to);
                for (number, sleeper) in taken {
                    let outcome = outcome.clone().map_or(Outcome::There, Outcome::Failed);
                    ended.push((number, sleeper, outcome));
                }
            }
        }
        let now = Instant::now();
        {
            let mut asleep = work.asleep.lock().unwrap();
            while asleep.by_time.first().is_some_and(|(by, _)| *by <= now) {
                let Some((_, number)) = asleep.by_time.pop_first() else {
                    break;
                };
                if let Some(sleeper) = asleep.take(number) {
                    ended.push((number, sleeper, Outcome::Late));
                }
            }
        }
        work.sleepers.fetch_sub(ended.len(), Ordering::SeqCst);
        for (number, sleeper, outcome) in ended {
            sleeper.task.waited(number, outcome);
        }
    }
}
