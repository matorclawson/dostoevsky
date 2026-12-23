//! A reset marker at p||term precedes ordered (generation, block) rows.
//! Each term cursor yields strictly increasing document offsets.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{BufReader, BufWriter};
const BLOCK: usize = 16 << 10;
pub(super) const PER_BLOCK: u64 = (BLOCK / 8) as u64;
fn prefix(exact: bool, id: &[u8]) -> Vec<u8> {
    mask(if exact { b'q' } else { b'p' }, id)
}
pub(super) fn contains(exact: bool, row: &DocRow, terms: &[Vec<u8>], id: &[u8]) -> bool {
    if exact {
        terms.iter().any(|t| t.as_slice() == &id[1..])
    } else {
        row.terms.iter().any(|i| i.to_be_bytes() == id)
    }
}
pub(super) fn block(id: u32, serial: u64, index: u64) -> Vec<u8> {
    let mut k = id_key(b'p', id);
    k.extend(serial.to_be_bytes());
    k.extend(index.to_be_bytes());
    k
}
pub(super) struct Postings<'a> {
    tables: std::slice::Iter<'a, Arc<packed::Batch>>,
    range: Option<packed::Range<'a>>,
    runs: std::slice::Iter<'a, Arc<store::Run>>,
    scan: Option<store::Scan<'a>>,
    start: Vec<u8>,
    buf: Vec<u8>,
    pos: usize,
    prev: Option<u64>,
}
impl<'a> Postings<'a> {
    pub(super) fn new(cut: &'a LiveCut, id: &[u8]) -> Result<Self> {
        let floor = cut
            .get(&prefix(cut.exact, id))?
            .map(|v| number(&v))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            tables: cut.mem.iter(),
            range: None,
            runs: cut.runs.iter(),
            scan: None,
            start: [prefix(cut.exact, id), floor.to_be_bytes().to_vec(), vec![0; 8]].concat(),
            buf: vec![],
            pos: 0,
            prev: None,
        })
    }
    pub(super) fn read(&mut self) -> Result<Option<u64>> {
        while self.pos == self.buf.len() {
            if self.scan.is_none() {
                let Some(run) = self.runs.next() else {
                    if self.range.is_none() {
                        let Some(m) = self.tables.next() else { return Ok(None) };
                        self.range = Some(m.range(&self.start));
                    }
                    if let Some((k, v)) = self.range.as_mut().unwrap().next() {
                        if k.starts_with(&self.start[..self.start.len() - 16]) {
                            if k.len() != self.start.len() {
                                return Err(bad());
                            }
                            if v.is_empty() || v.len() > BLOCK || v.len() % 8 != 0 {
                                return Err(bad());
                            }
                            self.buf = v;
                            self.pos = 0;
                            continue;
                        }
                    }
                    self.range = None;
                    continue;
                };
                self.scan = Some(run.scan(&self.start));
            }
            let Some((k, v)) = self.scan.as_mut().unwrap().read()? else {
                self.scan = None;
                continue;
            };
            if k < self.start {
                continue;
            }
            if !k.starts_with(&self.start[..self.start.len() - 16]) {
                self.scan = None;
                continue;
            }
            if k.len() != self.start.len() {
                return Err(bad());
            }
            if v.is_empty() || v.len() > BLOCK || v.len() % 8 != 0 {
                return Err(bad());
            }
            self.buf = v;
            self.pos = 0;
        }
        let off = number(&self.buf[self.pos..self.pos + 8])?;
        if self.prev.is_some_and(|x| off <= x) {
            return Err(bad());
        }
        self.prev = Some(off);
        self.pos += 8;
        Ok(Some(off))
    }
}
// Large results spill to a private unlinked file. Each worker bounds the
// amount buffered per term even when millions of offsets survive.
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    spill: Option<BufWriter<PageFile>>,
}
impl Output {
    fn push(&mut self, root: &Path, off: u64) -> Result<()> {
        if self.bytes.len() == 65536 {
            let mut file = None;
            for _ in 0..32 {
                static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let p = root.join(format!(
                    "purge-{}-{}.tmp",
                    std::process::id(),
                    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                ));
                match fs::OpenOptions::new().create_new(true).write(true).read(true).open(&p) {
                    Ok(f) => {
                        let f = ephemeral(f, &p).map_err(from_io)?;
                        fs::remove_file(p).map_err(from_io)?;
                        file = Some(f);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(from_io(e)),
                }
            }
            let mut writer = BufWriter::with_capacity(BLOCK, file.ok_or_else(limit)?);
            writer.write_all(&self.bytes).map_err(from_io)?;
            self.bytes = Vec::new();
            self.spill = Some(writer);
        }
        if let Some(w) = &mut self.spill {
            w.write_all(&off.to_le_bytes()).map_err(from_io)?
        } else {
            write_u64(&mut self.bytes, off)
        }
        Ok(())
    }
    fn reader(self) -> Result<Box<dyn Read>> {
        if let Some(w) = self.spill {
            let mut file = w.into_inner().map_err(|e| from_io(e.into_error()))?;
            file.rewind().map_err(from_io)?;
            Ok(Box::new(BufReader::new(file)))
        } else {
            Ok(Box::new(std::io::Cursor::new(self.bytes)))
        }
    }
}
impl SegmentWriter {
    pub fn purge_live_term(&self, ctx: &Context, base: &Arc<LiveCut>, term: &[u8]) -> Result<bool> {
        Ok(self.purge_live_terms(ctx, base, &[term])? != 0)
    }
    /// Explicit worker entry point. Up to 64 normalized terms share one sorted
    /// membership pass and one publication. A stale base returns zero.
    pub fn purge_live_terms(&self, ctx: &Context, base: &Arc<LiveCut>, terms: &[&[u8]]) -> Result<usize> {
        ctx.err()?;
        if terms.len() > 64 {
            return Err(limit());
        }
        let mut selected = BTreeMap::new();
        for &t in terms {
            if base.exact {
                let n = base.term_counts(t)?;
                if n.needs_purge() {
                    selected.insert(exact::id(t)?, n);
                }
            } else if let Some(id) = base.id(t)? {
                let n = base.counts(id)?;
                if n.needs_purge() {
                    selected.insert(id.to_be_bytes().to_vec(), n);
                }
            }
        }
        self.purge_ids(ctx, base, selected, base.debt.clone(), None)
    }

    /// Start at most one maintenance worker per writer. Reconstruct debt from
    /// counters, including after restart. Each job drains up to 64 terms.
    pub fn purge_live_debt_async(
        self: &Arc<Self>,
        ctx: Context,
        base: Arc<LiveCut>,
    ) -> Result<JoinHandle<Result<usize>>> {
        use std::sync::atomic::Ordering;
        ctx.err()?;
        if self.purge_busy.swap(true, Ordering::AcqRel) {
            return Err(limit());
        }
        let owner = self.clone();
        struct Busy(Arc<SegmentWriter>);
        impl Drop for Busy {
            fn drop(&mut self) {
                self.0.purge_busy.store(false, Ordering::Release)
            }
        }
        let guard = Busy(owner);
        std::thread::Builder::new()
            .name("live-purge".into())
            .spawn(move || {
                let writer = &guard.0;
                let mut debt = base.debt.clone();
                if base.blind {
                    let Some(plan) = exact::plan(&base, &ctx)? else {
                        return Ok(0);
                    };
                    debug_assert!(plan.visited <= 4096);
                    return writer.purge_ids(&ctx, &base, plan.terms, debt, Some(plan.tracker));
                }
                let selected = if base.exact {
                    exact::select(&base, &ctx)?
                } else {
                    debt.select(&base, &ctx)?
                        .into_iter()
                        .map(|(id, n)| (id.to_be_bytes().to_vec(), n))
                        .collect()
                };
                writer.purge_ids(&ctx, &base, selected, debt, None)
            })
            .map_err(from_io)
    }

    pub(super) fn purge_ids(
        &self,
        ctx: &Context,
        base: &Arc<LiveCut>,
        selected: BTreeMap<Vec<u8>, Counts>,
        mut debt: debt::Debt,
        tracker: Option<exact::Tracker>,
    ) -> Result<usize> {
        if tracker.is_none() && selected.is_empty() && debt == base.debt {
            return Ok(0);
        }
        let mut sources = Vec::new();
        let mut queue = BinaryHeap::new();
        for (id, &n) in &selected {
            let mut reader = Postings::new(base, id)?;
            if let Some(off) = reader.read()? {
                queue.push(Reverse((off, sources.len())))
            }
            sources.push((id.clone(), n, reader, Output::default(), Counts::default()));
        }
        let bits = base.forward.as_ref().filter(|f| f.accounted && base.mem.is_empty());
        let mut membership = store::Membership::new(base);
        let mut prev = None;
        let mut row = None;
        while let Some(Reverse((off, i))) = queue.pop() {
            ctx.err()?;
            if bits.is_none() && prev != Some(off) {
                row = membership
                    .get(off)?
                    .map(|v| {
                        if base.exact {
                            exact::decode(&base.expand_doc(off, v)?)
                        } else {
                            Ok((DocRow::decode(&v)?, vec![]))
                        }
                    })
                    .transpose()?;
                prev = Some(off);
            }
            let (id, _, reader, out, seen) = &mut sources[i];
            seen.physical += 1;
            if let Some(f) = bits {
                if f.live(off) {
                    out.push(&self.root, off)?;
                    seen.live += 1;
                }
            } else if let Some((doc, terms)) = &row {
                if !contains(base.exact, doc, terms, id) {
                    return Err(bad());
                }
                out.push(&self.root, off)?;
                seen.live += 1;
            }
            if let Some(next) = reader.read()? {
                queue.push(Reverse((next, i)))
            }
        }
        let mut counters = Rows::new();
        let mut outputs = std::collections::VecDeque::new();
        let mut estimate = 0;
        for (id, mut n, _, out, seen) in sources {
            if seen != n {
                return Err(bad());
            }
            if base.exact && !base.blind {
                counters.insert(exact::bucket(n, &id).ok_or_else(bad)?, vec![]);
                estimate += 1;
            }
            n.physical = n.live;
            counters.insert(mask(b'c', &id), n.encode());
            outputs.push_back((id, n.live, out.reader()?, 0u64));
            estimate += 2 + n.live.div_ceil(PER_BLOCK);
        }
        let mut slot = self.delta.lock().unwrap();
        if !slot.as_ref().is_some_and(|v| Arc::ptr_eq(v, base)) {
            return Ok(0);
        }
        for id in selected.keys() {
            if !base.exact {
                debt.remove(u32::from_be_bytes(id.as_slice().try_into().map_err(|_| bad())?));
            }
        }
        counters.insert(debt::KEY.to_vec(), debt.encode());
        estimate += 1;
        let mut next = base.fork();
        next.debt = debt;
        if let Some(t) = tracker {
            counters.insert(b"a".to_vec(), t.progress(base.head.count));
            estimate += 1;
            next.candidates = Arc::new(Mutex::new(t));
        }
        let serial = next.serial.checked_add(1).ok_or_else(limit)?;
        let mut counts = counters.into_iter();
        next.append_sorted(&self.root, estimate, || {
            if let Some(row) = counts.next() {
                return Ok(Some(row));
            }
            while let Some((id, left, reader, index)) = outputs.front_mut() {
                if *index == 0 {
                    *index = 1;
                    return Ok(Some((prefix(base.exact, id), serial.to_le_bytes().to_vec())));
                }
                if *left == 0 {
                    outputs.pop_front();
                    continue;
                }
                let size = (*left).min(PER_BLOCK);
                let mut data = vec![0; size as usize * 8];
                reader.read_exact(&mut data).map_err(from_io)?;
                let mut key = prefix(base.exact, id);
                key.extend(serial.to_be_bytes());
                key.extend((*index - 1).to_be_bytes());
                *index += 1;
                *left -= size;
                return Ok(Some((key, data)));
            }
            Ok(None)
        })?;
        if let Err(e) = next.save(&self.root, base) {
            *slot = None;
            return Err(e);
        }
        *slot = Some(Arc::new(next));
        Ok(selected.len())
    }
}
