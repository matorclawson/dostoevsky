//! Mirrors `retention.go`. Row 7 of the port, apart from what a segmented store needs of it: the checks every
//! retention makes, and the hand-over to the segment log. Rewriting a legacy journal is not ported yet.

use crate::errors::{Error, Kind, Result};
use crate::node::{closed, from_journal, invalid, not_owner, Context, Inner, Node, Partition};
use std::collections::BTreeMap;

impl Node {
    /// Removes records before each supplied offset. All existing groups must have committed at or beyond that
    /// offset. IDs belonging to removed records expire. Readers below the new floor are told the offset expired.
    /// Go's `Retain`.
    pub fn retain(&self, ctx: &Context, floors: &BTreeMap<Partition, i64>) -> Result<()> {
        let mut n = self.write_lock();
        if n.closed {
            return Err(closed());
        }
        n.journal().check().map_err(from_journal)?;
        ctx.err()?;
        // Go visits the floors in the order of its map, which is no order; here it is that of the partitions.
        for (p, floor) in floors {
            if n.owner(p)? != n.cfg.node {
                return Err(not_owner());
            }
            let Some((base, next, lagging)) = n.retention_view(p) else {
                if *floor != 0 {
                    return Err(invalid());
                }
                continue;
            };
            if *floor < base || *floor > next {
                return Err(invalid());
            }
            if lagging.is_some_and(|slowest| slowest < *floor) {
                return Err(Error::new(
                    Kind::Conflict,
                    format!(
                        "partition {{{} {}}} has a lagging consumer: checkpoint or message ID conflict",
                        p.topic, p.number
                    ),
                ));
            }
        }
        if n.segments.is_some() {
            return n.with_log(|n, log| n.segment_retain(log, floors));
        }
        Err(Error::not_ported("Retain on a legacy journal", 7))
    }
}

impl Inner {
    /// A partition's floor, its end and the position of its slowest group, or `None` for a partition the store
    /// knows nothing of. What Go reads from `lookupStream`.
    fn retention_view(&self, p: &Partition) -> Option<(i64, i64, Option<i64>)> {
        if let Some(log) = self.seg() {
            let state = log.state();
            let ps = state.part(state.pid(&p.key())?)?;
            return Some((ps.base, ps.next, ps.groups.values().map(|g| g.next).min()));
        }
        let s = self.streams.get(p)?;
        Some((s.base, s.base + s.count(), s.groups.values().map(|g| g.next).min()))
    }
}
