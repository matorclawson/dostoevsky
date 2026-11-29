//! Mirrors `migration.go`.

use crate::backup::publish_snapshot;
use crate::errors::{Error, Result};
use crate::node::{closed, from_journal, from_seg, invalid, Context, Inner, Node, Partition};
use crate::seglayer::{corrupt_log, SegError, SegLog};
use dostoevsky_format::frame3::{append_record3, time_to_nanos, Record3};
use std::path::Path;

impl Node {
    /// Creates a segmented copy of an open legacy node in a new directory. The source is locked during the
    /// copy. The destination follows `backup`'s contract for its path. Go's `MigrateSegmented`.
    pub fn migrate_segmented(&self, ctx: &Context, dir: &Path) -> Result<()> {
        let n = self.write_lock();
        if n.closed {
            return Err(closed());
        }
        n.journal().check().map_err(from_journal)?;
        if n.segments.is_some() {
            return Err(invalid());
        }
        ctx.err()?;
        publish_snapshot(dir, |stage| {
            let dst = Node::open_segmented(stage, &n.cfg)?;
            let copied = dst.write_lock().with_log(|to, log| n.copy_into(ctx, to, log));
            // Closed whatever the copy did, as Go's deferred close does.
            copied.and(dst.close())
        })
    }
}

impl Inner {
    /// Writes this legacy node's floors, records and groups into the segment log of `to`, a new segmented node.
    fn copy_into(&self, ctx: &Context, to: &mut Inner, log: &mut SegLog) -> Result<()> {
        let state_error = |e| from_seg(SegError::Log(e));
        for (p, s) in &self.streams {
            let (pid, _) = log.state.ensure(p.key()).map_err(state_error)?;
            let ps = log.state.part_mut(pid).expect("just ensured");
            (ps.base, ps.next) = (s.base, s.base);
        }
        let roll = |log: &mut SegLog| {
            let id = log.active.as_ref().expect("an open store has an active segment").id + 1;
            let cp = log.state.snapshot(id, id);
            Inner::segment_roll(log, &cp)
        };
        roll(log)?;
        for (p, s) in &self.streams {
            let pid = log.state.pid(&p.key()).expect("ensured above");
            let mut frames: Vec<u8> = Vec::new();
            // Each record of the batch: its offset, its time, its ID, and where its frame starts.
            let mut batch: Vec<(u64, i64, Vec<u8>, usize)> = Vec::new();
            let flush = |log: &mut SegLog, frames: &mut Vec<u8>, batch: &mut Vec<(u64, i64, Vec<u8>, usize)>| {
                if batch.is_empty() {
                    return Ok(());
                }
                to.segment_append(log, frames, 0, true)?;
                let start = log.active.as_ref().expect("checked by the append").end - frames.len() as i64;
                for (offset, time, id, at) in batch.drain(..) {
                    log.state.apply_record(pid, offset).map_err(state_error)?;
                    let seen = Record3 {
                        partition: pid,
                        offset,
                        time,
                        id: &id,
                        ..Default::default()
                    };
                    log.observe(&seen, start + at as i64);
                }
                frames.clear();
                Ok::<(), Error>(())
            };
            for i in 0..s.count() {
                ctx.err()?;
                let entry = self.journal().read(s.location(i)).map_err(from_journal)?;
                let r = match &entry.record {
                    Some(r) if Partition::new(&r.topic, r.number) == *p && r.offset == s.base + i => r,
                    _ => return Err(from_seg(corrupt_log(""))),
                };
                let stamp = time_to_nanos(r.time).map_err(|e| Error::other(e.to_string()))?;
                let at = frames.len();
                let rec = Record3 {
                    partition: pid,
                    offset: r.offset as u64,
                    time: stamp,
                    key: r.key.as_bytes(),
                    id: r.id.as_bytes(),
                    value: r.value.get().unwrap_or_default(),
                };
                append_record3(&mut frames, &rec).map_err(|e| from_seg(SegError::Frame(e)))?;
                batch.push((rec.offset, stamp, r.id.as_bytes().to_vec(), at));
                if frames.len() >= 1 << 20 || batch.len() >= 256 {
                    flush(log, &mut frames, &mut batch)?;
                }
            }
            flush(log, &mut frames, &mut batch)?;
            let groups = s
                .groups
                .iter()
                .map(|(g, pos)| {
                    let position = crate::logstate::Position {
                        next: pos.next,
                        state: pos.state.clone().filter(|state| !state.is_empty()),
                    };
                    (g.as_bytes().to_vec(), position)
                })
                .collect();
            log.state.part_mut(pid).expect("ensured above").groups = groups;
        }
        ctx.err()?;
        roll(log)
    }
}
