//! Mirrors `wireserver/sequencer.go`. Row 11 of the port.

use crate::conn::{Conn, Request};
use crate::server::Store;
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::node::{Context, Message, Partition, Record};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_wire::wire::{Reply, Type};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// A group is bounded like the node's own publish queue. One publish above the byte bound goes alone.
const MAX_GROUP: usize = 64;
const MAX_GROUP_BYTES: usize = 1 << 20;

pub(crate) struct Write {
    pub(crate) c: Arc<Conn>,
    pub(crate) r: Request,
    /// The frame's bytes are still out of the request pool. They go back once, whoever gives them.
    holds: AtomicBool,
}

#[derive(Default)]
struct Pending {
    writes: VecDeque<Write>,
    stop: bool,
    /// The writes thread is applying a group.
    running: bool,
    /// The writes thread sleeps until it is told.
    waiting: bool,
    /// A thread of the loop is applying a write that came alone (`Sequencer::settle`).
    kept: bool,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    more: Condvar,
}

/// Applies every PUBLISH and COMMIT of the server in arrival order, which keeps each connection's order.
/// Publishes that queued up while the disk was busy go to the store as one batch, under one sync. What is queued
/// is bounded by the request pool, whose bytes each write holds until it is durable or has failed.
///
/// One write is applied at a time, by one of two: the writes thread, which takes the groups, or the thread of
/// the loop that read a write when nothing else was queued or being applied (`settle`). That one is on its way
/// to the disk without waiting for a sleeping thread to wake up, which is most of what a lone producer waited
/// for beside the disk.
pub(crate) struct Sequencer {
    store: Arc<dyn Store>,
    queue: Arc<Queue>,
    /// Go's `done` channel: the thread that runs the writes, until it has been waited for.
    running: Mutex<Option<JoinHandle<()>>>,
}

impl Sequencer {
    pub(crate) fn start(store: Arc<dyn Store>) -> std::io::Result<Sequencer> {
        let queue = Arc::new(Queue::default());
        let running = {
            let (queue, store) = (queue.clone(), store.clone());
            std::thread::Builder::new()
                .name("dostoevsky-writes".into())
                .spawn(move || {
                    while let Some(group) = queue.take() {
                        apply_or_close(&*store, group);
                    }
                })?
        };
        Ok(Sequencer {
            store,
            queue,
            running: Mutex::new(Some(running)),
        })
    }

    /// Queues a write behind those that came before it. Only the loop calls it, in a turn, and calls `settle`
    /// when the turns of its round are over: until then nobody is told of the write.
    pub(crate) fn add(&self, w: Write) {
        self.queue.pending.lock().unwrap().writes.push_back(w);
    }

    /// What the loop does with the writes of its round, once the round's turns are over. One write, with none
    /// queued before it and none being applied, is given back for the caller to apply (`apply_kept`); anything
    /// else is the writes thread's, which is told if it sleeps. So the writes of a round are one group, and
    /// the thread that takes them is woken once.
    pub(crate) fn settle(&self) -> Option<Write> {
        let mut pending = self.queue.pending.lock().unwrap();
        match settled(pending.writes.len(), pending.running || pending.kept, pending.stop) {
            Settled::Left => None,
            Settled::Kept => {
                pending.kept = true;
                pending.writes.pop_front()
            }
            Settled::Given => {
                let tell = pending.waiting;
                drop(pending);
                if tell {
                    self.queue.more.notify_all();
                }
                None
            }
        }
    }

    /// Applies the write `settle` gave back, on the caller's thread, and lets the queue go on.
    pub(crate) fn apply_kept(&self, w: Write) {
        apply_or_close(&*self.store, vec![w]);
        let mut pending = self.queue.pending.lock().unwrap();
        pending.kept = false;
        let tell = pending.waiting || pending.stop;
        drop(pending);
        if tell {
            self.queue.more.notify_all();
        }
    }

    /// Runs what is queued and stops. No add may follow it.
    pub(crate) fn close(&self) {
        self.queue.pending.lock().unwrap().stop = true;
        self.queue.more.notify_all();
        if let Some(running) = self.running.lock().unwrap().take() {
            let _ = running.join();
        }
        // A write that a thread of the loop kept is applied by that thread, whatever happens here.
        let mut pending = self.queue.pending.lock().unwrap();
        while pending.kept {
            pending = self.queue.more.wait(pending).unwrap();
        }
    }
}

/// What becomes of the writes queued when a round of the loop is over.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// Nothing is queued, or a write is being applied: whoever applies it takes what is queued afterwards.
    Left,
    /// One write, and nothing before it: the loop's thread applies it.
    Kept,
    /// The writes thread takes them.
    Given,
}

/// `queued` writes wait; `applying` says one is being applied now, by either thread; `stop` that the sequencer
/// is closing, which the writes thread alone sees through.
fn settled(queued: usize, applying: bool, stop: bool) -> Settled {
    match queued {
        0 => Settled::Left,
        _ if applying => Settled::Left,
        1 if !stop => Settled::Kept,
        _ => Settled::Given,
    }
}

/// How many writes at the head of the queue go together: one commit, or the run of publishes within the bounds.
/// Each item says whether the write is a publish, and its frame's size. Go's `take`, the counting.
fn head_run(mut heads: impl Iterator<Item = (bool, usize)>) -> usize {
    let Some((publish, mut bytes)) = heads.next() else {
        return 0;
    };
    let mut n = 1;
    if publish {
        for (publish, size) in heads {
            if n >= MAX_GROUP || !publish || bytes + size > MAX_GROUP_BYTES {
                break;
            }
            bytes += size;
            n += 1;
        }
    }
    n
}

impl Queue {
    /// One commit, or the run of publishes at the head of the queue. `None` when stopped and empty. It waits
    /// while a thread of the loop applies the write it kept: one write is applied at a time.
    fn take(&self) -> Option<Vec<Write>> {
        let mut pending = self.pending.lock().unwrap();
        pending.running = false;
        while pending.writes.is_empty() || pending.kept {
            if pending.stop && pending.writes.is_empty() {
                return None;
            }
            pending.waiting = true;
            pending = self.more.wait(pending).unwrap();
            pending.waiting = false;
        }
        pending.running = true;
        let n = head_run(pending.writes.iter().map(|w| (w.r.typ == Type::PUBLISH, w.r.size)));
        Some(pending.writes.drain(..n).collect())
    }
}

fn publication(r: &Request) -> Publication {
    Publication {
        topic: r.topic.clone(),
        message: Message {
            key: r.key.clone(),
            value: Some(r.value.clone()),
            id: r.message_id.clone(),
        },
    }
}

pub(crate) fn partition(r: &Request) -> Partition {
    Partition {
        topic: r.topic.clone(),
        number: i64::from(r.partition),
    }
}

/// After one of these from a batch, each publish is resolved on its own.
fn alone(e: &Error) -> bool {
    e.is(Kind::Owner) || e.is(Kind::Conflict) || e.is(Kind::Invalid) || e.is(Kind::Limit)
}

/// Writes a group. The writes run to completion even if their connections have closed.
/// Applies a group, and if the store panics under it, closes the connections of its writes and goes on. A
/// write that is applied outside a turn must cost no more than a turn that panics does: its connection, and
/// not the thread, which is the loop or the only one that applies groups; a thread lost here would leave every
/// later write waiting for one that never ends. In Go a panic in a goroutine ends the process, and the command
/// has it end this one.
///
/// Every connection of the group is closed, because nobody knows which write the store fell under. A write of
/// the group that was already durable, with its reply queued, loses that reply with its connection; a client
/// that sends it again with its message ID gets its record.
///
/// A write the panic left unfinished gives its frame's bytes back to the request pool here. Every request
/// takes from that pool, a read and a ping too, so bytes that stayed out would in the end leave the server
/// answering nobody.
fn apply_or_close(store: &dyn Store, group: Vec<Write>) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply(store, &group))).is_err() {
        for w in &group {
            w.give_back();
            w.c.close();
        }
    }
}

fn apply(store: &dyn Store, group: &[Write]) {
    let ctx = Context::background();
    let first = &group[0];
    if first.r.typ == Type::COMMIT {
        let q = &first.r;
        let gave = store.commit(&ctx, &partition(q), &q.group, q.offset as i64, Some(&q.value));
        let ok = Reply {
            typ: Type::COMMIT_OK,
            request_id: q.request_id,
            ..Default::default()
        };
        first.finish(&ok, gave.err(), true);
        return;
    }
    if group.len() > 1 {
        let items: Vec<Publication> = group.iter().map(|w| publication(&w.r)).collect();
        // The batch is validated before anything is written, so after one of these each publish is resolved on
        // its own: one conflicting retry must not fail another sender's publish.
        match store.publish_batch(&ctx, &items) {
            Err(e) if alone(&e) => {}
            Err(e) => {
                for w in group {
                    w.published(Err(e.clone()), false);
                }
                return;
            }
            Ok(records) => {
                for (w, rec) in group.iter().zip(records) {
                    w.published(Ok(rec), false);
                }
                return;
            }
        }
    }
    // The reply of a write that went alone is written from here (`Conn::answer_here`). Those of a group are
    // left to the loop, which writes them while this thread is at the next group.
    let alone = group.len() == 1;
    for w in group {
        let item = publication(&w.r);
        w.published(store.publish(&ctx, &item.topic, item.message), alone);
    }
}

impl Write {
    pub(crate) fn new(c: Arc<Conn>, r: Request) -> Write {
        Write {
            c,
            r,
            holds: AtomicBool::new(true),
        }
    }

    /// Gives the frame's bytes back to the request pool, unless they have gone back already.
    fn give_back(&self) {
        if self.holds.swap(false, Ordering::SeqCst) {
            self.c.server().requests.give(self.r.size);
        }
    }

    fn published(&self, gave: Result<Record, Error>, here: bool) {
        let (rec, err) = match gave {
            Ok(rec) => (rec, None),
            Err(e) => (Record::default(), Some(e)),
        };
        let ok = Reply {
            typ: Type::PUBLISH_OK,
            request_id: self.r.request_id,
            partition: rec.number as u16,
            offset: rec.offset as u64,
            ..Default::default()
        };
        self.finish(&ok, err, here);
    }

    /// Gives back the frame's bytes and queues the reply, or writes it (`here`).
    fn finish(&self, ok: &Reply, err: Option<Error>, here: bool) {
        self.give_back();
        match err {
            Some(e) => self.c.refuse(&self.r, &e),
            None if here => self.c.answer_here(ok, self.r.size),
            None => self.c.answer(ok, self.r.size, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write is kept by the loop's thread only when it is the one write there is: nothing queued before it
    /// and nothing being applied, so the order of arrival is the order of the store whoever applies.
    #[test]
    fn only_a_write_that_came_alone_is_kept() {
        crate::testing::limit();
        assert_eq!(settled(0, false, false), Settled::Left);
        assert_eq!(settled(1, false, false), Settled::Kept);
        assert_eq!(settled(2, false, false), Settled::Given);
        assert_eq!(settled(64, false, false), Settled::Given);
        // While a write is being applied, by either thread, what comes waits for it.
        assert_eq!(settled(1, true, false), Settled::Left);
        assert_eq!(settled(5, true, false), Settled::Left);
        // A closing sequencer keeps nothing: its own thread runs what is queued and stops.
        assert_eq!(settled(1, false, true), Settled::Given);
        assert_eq!(settled(0, false, true), Settled::Left);
    }

    #[test]
    fn a_commit_goes_alone_and_publishes_go_together_within_the_bounds() {
        crate::testing::limit();
        let publish = |size| (true, size);
        let commit = (false, 100);
        assert_eq!(head_run(std::iter::empty()), 0);
        assert_eq!(head_run([commit, publish(1), publish(1)].into_iter()), 1);
        assert_eq!(head_run([publish(1), publish(1), commit, publish(1)].into_iter()), 2);
        assert_eq!(head_run(std::iter::repeat_n(publish(1), 200)), MAX_GROUP);
        // The bytes of the group may reach the bound and not pass it.
        let half = MAX_GROUP_BYTES / 2;
        assert_eq!(head_run([publish(half), publish(half), publish(1)].into_iter()), 2);
        assert_eq!(head_run([publish(half), publish(half + 1)].into_iter()), 1);
        // One publish above the bound goes alone.
        assert_eq!(head_run([publish(MAX_GROUP_BYTES + 1), publish(1)].into_iter()), 1);
    }
}
