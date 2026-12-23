//! Scheduling hints. Freeze each overflow sweep so new debt cannot rewind it.
use super::*;
const MAX: usize = 4096;
pub(super) const KEY: &[u8] = b"b";
type Slabs = BTreeMap<u32, (u32, u32)>;
#[derive(Default, Clone, PartialEq)]
pub(super) struct Debt {
    ranks: BTreeMap<u32, (u64, u64)>,
    queue: BTreeSet<(u64, u32)>,
    tick: u64,
    sweep: Slabs,
    pending: Slabs,
}
impl Debt {
    pub(super) fn queued(&self, id: u32) -> bool {
        self.ranks.contains_key(&id)
    }
    pub(super) fn recheck(&mut self, id: u32) {
        self.remove(id);
        self.defer(id)
    }
    fn defer(&mut self, id: u32) {
        let r = self.pending.entry(id >> 16).or_insert((id, id));
        r.0 = r.0.min(id);
        r.1 = r.1.max(id)
    }
    fn range(&mut self, mut lo: u32, hi: u32, last: u32) -> Result<()> {
        if (lo == 0) != (hi == 0) || lo > hi || hi > last {
            return Err(bad());
        }
        while lo != 0 {
            let end = hi.min(lo | 65535);
            self.defer(lo);
            self.defer(end);
            if end == hi {
                break;
            }
            lo = end + 1;
        }
        Ok(())
    }
    pub(super) fn remove(&mut self, id: u32) {
        if let Some((rank, _)) = self.ranks.remove(&id) {
            self.queue.remove(&(rank, id));
        }
    }
    pub(super) fn update(&mut self, id: u32, n: Counts) {
        let since = self.ranks.get(&id).map_or(self.tick, |r| r.1);
        self.remove(id);
        if !n.needs_purge() {
            return;
        }
        self.tick = self.tick.saturating_add(1);
        let rank = if n.live == 0 {
            u64::MAX
        } else {
            ((n.physical as u128 * 65536 / n.live as u128).min(u64::MAX as u128)) as u64
        };
        self.queue.insert((rank, id));
        self.ranks.insert(id, (rank, since));
        if self.queue.len() > MAX {
            let (_, lost) = self.queue.pop_first().unwrap();
            self.ranks.remove(&lost);
            self.defer(lost)
        }
    }
    pub(super) fn select(&mut self, base: &LiveCut, ctx: &Context) -> Result<BTreeMap<u32, Counts>> {
        let mut selected = BTreeMap::new();
        let quota = 16.max(64usize.saturating_sub(self.queue.len()));
        for _ in 0..MAX {
            ctx.err()?;
            if self.sweep.is_empty() {
                self.sweep = std::mem::take(&mut self.pending)
            }
            let Some(mut slot) = self.sweep.first_entry() else {
                break;
            };
            let (id, end) = *slot.get();
            if id == end {
                slot.remove();
            } else {
                slot.get_mut().0 += 1
            }
            if self.ranks.contains_key(&id) {
                continue;
            }
            let n = base.counts(id)?;
            if n.needs_purge() {
                selected.insert(id, n);
            }
            if selected.len() >= quota {
                break;
            }
        }
        // Serve at least one old queued item even under a permanently hot head.
        let oldest = self.ranks.iter().min_by_key(|(_, r)| r.1).map(|(&id, _)| id);
        for id in oldest.into_iter().chain(self.queue.iter().rev().map(|&(_, id)| id)) {
            if selected.len() == 64 {
                break;
            }
            if selected.contains_key(&id) {
                continue;
            }
            let n = base.counts(id)?;
            if !n.needs_purge() {
                return Err(bad());
            }
            selected.insert(id, n);
        }
        Ok(selected)
    }
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut b = vec![];
        write_u32(&mut b, u32::MAX);
        write_u32(&mut b, 0);
        write_u64(&mut b, self.tick);
        for slabs in [&self.sweep, &self.pending] {
            write_u32(&mut b, slabs.len() as u32);
            for &(lo, hi) in slabs.values() {
                write_u32(&mut b, lo);
                write_u32(&mut b, hi)
            }
        }
        for (&id, &(rank, since)) in &self.ranks {
            write_u32(&mut b, id);
            write_u64(&mut b, rank);
            write_u64(&mut b, since)
        }
        b
    }
    pub(super) fn recover(base: &LiveCut) -> Result<Self> {
        let mut d = Self::default();
        let Some(bytes) = base.get(KEY)? else {
            if base.last_id > 0 {
                d.range(1, base.last_id, base.last_id)?
            }
            return Ok(d);
        };
        let mut c = Cursor::new(&bytes);
        let lo = c.u32().ok_or_else(bad)?;
        let hi = c.u32().ok_or_else(bad)?;
        let new = (lo, hi) == (u32::MAX, 0);
        if new {
            d.tick = c.u64().ok_or_else(bad)?;
            for slabs in [&mut d.sweep, &mut d.pending] {
                let n = c.u32().ok_or_else(bad)?;
                if n > 65536 {
                    return Err(bad());
                }
                for _ in 0..n {
                    let a = c.u32().ok_or_else(bad)?;
                    let b = c.u32().ok_or_else(bad)?;
                    if a == 0
                        || a > b
                        || b > base.last_id
                        || a >> 16 != b >> 16
                        || slabs.insert(a >> 16, (a, b)).is_some()
                    {
                        return Err(bad());
                    }
                }
            }
        } else {
            d.range(lo, hi, base.last_id)?
        }
        while !c.finished() {
            let id = c.u32().ok_or_else(bad)?;
            let rank = c.u64().ok_or_else(bad)?;
            let age = if new { c.u64().ok_or_else(bad)? } else { 0 };
            if id == 0
                || id > base.last_id
                || age > d.tick
                || d.queue.len() >= MAX
                || d.ranks.insert(id, (rank, age)).is_some()
            {
                return Err(bad());
            }
            d.queue.insert((rank, id));
        }
        Ok(d)
    }
}
impl LiveCut {
    pub fn live_debt_pending(&self) -> bool {
        !self.debt.queue.is_empty() || !self.debt.pending.is_empty() || !self.debt.sweep.is_empty()
    }
}
#[cfg(test)]
mod tests {
    use super::super::super::super::tests::temp_store_dir;
    use super::*;
    #[test]
    fn delta_high_ids_and_overflow_resume() -> Result<()> {
        let root = temp_store_dir("debt-cursor");
        let ctx = Context::background();
        let w = SegmentWriter::open(&root, &ctx)?;
        let mut cut = LiveCut {
            last_id: 5_000_000,
            ..LiveCut::default()
        };
        let mut rows = Rows::new();
        let n = Counts { physical: 250, live: 1 };
        // Only high IDs have rows. A scan from ID one would fail immediately.
        for id in 4_000_001..=4_010_000 {
            cut.debt.update(id, n);
            rows.insert(id_key(b'c', id), n.encode());
        }
        assert_eq!(cut.debt.queue.len(), 4096);
        assert_eq!(cut.debt.pending.values().next().unwrap().0, 4_000_001);
        rows.insert(KEY.to_vec(), cut.debt.encode());
        cut.append_run(&w.root, rows)?;
        cut.save(&w.root, &LiveCut::default())?;
        let mut cut = LiveCut::load(&w.root)?;
        let mut seen = BTreeSet::new();
        let mut rounds = 0;
        while cut.live_debt_pending() {
            let mut debt = cut.debt.clone();
            let selected = debt.select(&cut, &ctx)?;
            for &id in selected.keys() {
                assert!(seen.insert(id));
                debt.remove(id);
            }
            rounds += 1;
            if rounds == 65 {
                let mut persisted = cut.fork();
                persisted.append_run(&w.root, Rows::from([(KEY.to_vec(), debt.encode())]))?;
                persisted.save(&w.root, &cut)?;
                cut = LiveCut::load(&w.root)?;
                assert!(cut.debt.sweep.values().next().unwrap().0 > 4_000_001);
            } else {
                cut.debt = debt;
            }
            assert!(rounds <= 157);
        }
        assert_eq!(rounds, 157);
        assert_eq!(seen.len(), 10000);
        drop(w);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)
    }
    #[test]
    fn delta_overflow_under_full_queue() -> Result<()> {
        let root = temp_store_dir("full-debt");
        let ctx = Context::background();
        let w = SegmentWriter::open(&root, &ctx)?;
        let mut cut = LiveCut {
            last_id: 5_000_000,
            ..LiveCut::default()
        };
        let mut rows = Rows::new();
        for id in (100..4196).chain(5..21).chain([4_000_000]) {
            let n = Counts {
                physical: if (100..4196).contains(&id) { 1000 } else { 3 },
                live: 1,
            };
            cut.debt.update(id, n);
            rows.insert(id_key(b'c', id), n.encode());
        }
        cut.append_run(&w.root, rows)?;
        let mut d = cut.debt.clone();
        let first = d.select(&cut, &ctx)?;
        assert_eq!(first.len(), 64);
        assert!((5..21).all(|id| first.contains_key(&id)));
        d.defer(5);
        assert!(d.select(&cut, &ctx)?.contains_key(&4_000_000));
        drop(w);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)
    }
}
