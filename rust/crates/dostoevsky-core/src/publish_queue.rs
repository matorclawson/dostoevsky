//! Mirrors `publish_queue.go`.
//!
//! One isolated caller writes inline. Only callers that arrive during a write enqueue. Overflow falls back to the
//! ordinary node lock for backpressure.

use crate::errors::{Error, Result};
use crate::node::{conflict, invalid, limit, not_owner, Context, Inner, Message, Node, Partition, Record};
use crate::publish_batch::Publication;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_QUEUED_PUBLISHES: usize = 64;
const MAX_QUEUED_BYTES: usize = 1 << 20;
/// After a group of two or more is acknowledged, the drainer waits at most this long for the callers it just
/// released to queue their next calls before it takes the next group (see `gather`). A lone caller never waits.
const GATHER_LIMIT: Duration = Duration::from_micros(100);

/// A call that waits for the drainer. Go's `queuedPublish`; the channel it closes is the condition here.
struct QueuedPublish {
    ctx: Context,
    partition: Partition,
    msg: Message,
    outcome: Mutex<Option<Result<Record>>>,
    done: Condvar,
}

#[derive(Default)]
struct Pending {
    active: bool,
    calls: Vec<Arc<QueuedPublish>>,
    bytes: usize,
}

/// Go's `publishQueue`.
#[derive(Default)]
pub(crate) struct PublishQueue {
    pending: Mutex<Pending>,
    /// The journal writes attempted for `publish` calls (an inline write is a group of one) and the calls in
    /// them. They are counted when a write is attempted, before it succeeds or fails, so they are not a measure
    /// of durable records. Tests read them to check how calls are batched.
    group_attempts: AtomicI64,
    call_attempts: AtomicI64,
}

fn held<T>(r: std::result::Result<T, std::sync::PoisonError<T>>) -> T {
    r.unwrap_or_else(|e| e.into_inner())
}

impl PublishQueue {
    fn note(&self, size: usize) {
        self.group_attempts.fetch_add(1, Ordering::Relaxed);
        self.call_attempts.fetch_add(size as i64, Ordering::Relaxed);
    }

    fn take(&self) -> Vec<Arc<QueuedPublish>> {
        let mut q = held(self.pending.lock());
        let batch = std::mem::take(&mut q.calls);
        q.bytes = 0;
        q.active = !batch.is_empty();
        batch
    }

    /// Gives the callers that were just acknowledged a moment to come back with their next calls. With many
    /// synchronous producers every caller of a group is waiting for that group, so the queue is empty the instant
    /// they are released; taking it then ends the drain, and the next arrival writes alone while the rest pile up
    /// behind it, so groups alternate between one and many. Waiting until about as many calls are pending as were
    /// released (or the limit, whichever comes first) keeps the groups full. Only groups of two or more wait, so a
    /// single producer sees no delay, and the wait never delays an acknowledgment: it happens after the group's
    /// callers have been released.
    fn gather(&self, released: usize) {
        if released < 2 {
            return;
        }
        let deadline = Instant::now() + GATHER_LIMIT;
        loop {
            let pending = held(self.pending.lock()).calls.len();
            if pending >= released || Instant::now() >= deadline {
                return;
            }
            std::thread::yield_now();
        }
    }
}

impl Node {
    /// How many writes `publish` calls have attempted, and how many calls were in them.
    pub fn publish_attempts(&self) -> (i64, i64) {
        let q = &self.publishes;
        (
            q.group_attempts.load(Ordering::Relaxed),
            q.call_attempts.load(Ordering::Relaxed),
        )
    }

    /// Go's `schedulePublish`.
    pub(crate) fn schedule_publish(self: &Arc<Self>, ctx: &Context, p: Partition, m: Message) -> Result<Record> {
        let q = &self.publishes;
        let mut pending = held(q.pending.lock());
        // An idle node writes inline, with no queue bookkeeping beyond this check. It must not do so while a
        // drainer is active: a call that wrote alone in the gap between two groups would split the group the
        // drainer is gathering.
        if !pending.active {
            if let Ok(mut n) = self.inner.try_write() {
                drop(pending);
                q.note(1);
                return n.publish_locked(ctx, &p, m);
            }
        }
        ctx.err()?;
        if !pending.active {
            pending.active = true;
            drop(pending);
            let written = {
                let mut n = self.write_lock();
                q.note(1);
                n.publish_locked(ctx, &p, m)
            };
            let batch = q.take();
            if !batch.is_empty() {
                let node = self.clone();
                std::thread::spawn(move || node.drain_publishes(batch));
            }
            return written;
        }
        let size = p.topic.len() + m.id.len() + m.key.len() + m.value.as_ref().map_or(0, Vec::len);
        if pending.calls.len() >= MAX_QUEUED_PUBLISHES || size > MAX_QUEUED_BYTES - pending.bytes {
            drop(pending);
            let mut n = self.write_lock();
            q.note(1);
            return n.publish_locked(ctx, &p, m);
        }
        let w = Arc::new(QueuedPublish {
            ctx: ctx.clone(),
            partition: p,
            msg: m,
            outcome: Mutex::new(None),
            done: Condvar::new(),
        });
        pending.calls.push(w.clone());
        pending.bytes += size;
        drop(pending);
        let mut outcome = held(w.outcome.lock());
        loop {
            match outcome.take() {
                Some(result) => return result,
                None => outcome = held(w.done.wait(outcome)),
            }
        }
    }

    /// Go's `drainPublishes`.
    fn drain_publishes(&self, mut batch: Vec<Arc<QueuedPublish>>) {
        while !batch.is_empty() {
            let outcomes = {
                let mut n = self.write_lock();
                self.publishes.note(batch.len());
                write_queued(&mut n, &batch)
            };
            let released = batch.len();
            for (w, outcome) in batch.iter().zip(outcomes) {
                *held(w.outcome.lock()) = Some(outcome);
                w.done.notify_all();
            }
            self.publishes.gather(released);
            batch = self.publishes.take();
        }
    }
}

/// Go compares a batch's error with four of its sentinels themselves, not with what wraps them.
fn is_sentinel(e: &Error) -> bool {
    [not_owner(), conflict(), invalid(), limit()].contains(e)
}

/// Writes one group, and gives every call in it its answer. Go's `writeQueued`.
fn write_queued(n: &mut Inner, batch: &[Arc<QueuedPublish>]) -> Vec<Result<Record>> {
    if batch.len() > 1 {
        let ended: Vec<Option<Error>> = batch.iter().map(|w| w.ctx.err().err()).collect();
        let items: Vec<Publication> = batch
            .iter()
            .zip(&ended)
            .filter(|(_, ended)| ended.is_none())
            .map(|(w, _)| Publication {
                topic: w.partition.topic.clone(),
                message: w.msg.clone(),
            })
            .collect();
        if items.is_empty() {
            return ended.into_iter().map(|e| Err(e.expect("every call ended"))).collect();
        }
        match n.publish_batch_locked(&Context::background(), &items) {
            // Batch validation precedes I/O. Resolve these calls independently so one conflicting retry cannot
            // reject another caller's valid publication.
            Err(e) if is_sentinel(&e) => {}
            written => {
                let mut records = written.map(Vec::into_iter);
                return ended
                    .into_iter()
                    .map(|ended| match (ended, &mut records) {
                        (Some(e), _) => Err(e),
                        (None, Ok(records)) => Ok(records.next().expect("one record for each item")),
                        (None, Err(e)) => Err(e.clone()),
                    })
                    .collect();
            }
        }
    }
    batch
        .iter()
        .map(|w| n.publish_locked(&w.ctx, &w.partition, w.msg.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Config;
    use dostoevsky_format::gobind::Slice;

    fn queued(ctx: &Context, value: &str, id: &str) -> Arc<QueuedPublish> {
        Arc::new(QueuedPublish {
            ctx: ctx.clone(),
            partition: Partition::new("events", 0),
            msg: Message {
                key: String::new(),
                value: Some(value.as_bytes().to_vec()),
                id: id.to_string(),
            },
            outcome: Mutex::new(None),
            done: Condvar::new(),
        })
    }

    #[test]
    fn a_group_is_one_write_unless_a_call_in_it_must_be_refused_alone() {
        crate::testing::limit();
        let _turn = crate::seam::test_turn();
        for segmented in [false, true] {
            let dir = std::env::temp_dir().join(format!("dostoevsky-queue-{segmented}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut nodes = Slice::default();
            nodes.set(vec!["a".to_string()]);
            let config = Config {
                node: "a".into(),
                nodes,
                topics: Some(vec![("events".into(), 1)]),
            };
            let node = if segmented {
                Node::open_segmented(&dir, &config).unwrap()
            } else {
                Node::open(&dir, &config).unwrap()
            };
            let size = |n: &Node| n.journal_size();
            let ctx = Context::background();
            let (ended, cancel) = Context::with_cancel();
            cancel.cancel();
            // Three calls, one of which gave up while it waited: the other two are written together.
            let group = [
                queued(&ctx, "a", "a"),
                queued(&ended, "gone", ""),
                queued(&ctx, "b", ""),
            ];
            let outcomes = write_queued(&mut node.write_lock(), &group);
            let offsets: Vec<_> = outcomes
                .iter()
                .map(|o| o.as_ref().map(|r| r.offset).map_err(Error::code))
                .collect();
            assert_eq!(offsets, [Ok(0), Err("other"), Ok(1)]);
            assert_eq!(outcomes[1].as_ref().unwrap_err().message(), "context canceled");
            // A call that conflicts is refused alone, and the calls beside it are written.
            let before = size(&node);
            let group = [
                queued(&ctx, "c", ""),
                queued(&ctx, "not a", "a"),
                queued(&ctx, "a", "a"),
                queued(&ctx, "d", ""),
            ];
            let outcomes = write_queued(&mut node.write_lock(), &group);
            let offsets: Vec<_> = outcomes
                .iter()
                .map(|o| o.as_ref().map(|r| r.offset).map_err(Error::code))
                .collect();
            assert_eq!(offsets, [Ok(2), Err("conflict"), Ok(0), Ok(3)]);
            assert!(size(&node) > before);
            // A group in which every call gave up writes nothing.
            let before = size(&node);
            let outcomes = write_queued(
                &mut node.write_lock(),
                &[queued(&ended, "x", ""), queued(&ended, "y", "")],
            );
            assert!(outcomes.iter().all(Result::is_err));
            assert_eq!(size(&node), before);
            node.close().unwrap();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
