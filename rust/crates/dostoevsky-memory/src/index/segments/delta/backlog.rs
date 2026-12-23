//! Large catch-up windows. Sort output externally and publish one immutable run.
//! Only pass one decides visibility. A second chain check protects the reread.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{BufReader, BufWriter};
type Pair = (Vec<u8>, Vec<u8>);
const CHUNK: usize = 4 << 20;
pub(super) fn scratch(root: &Path) -> Result<PageFile> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let file = loop {
        let p = root.join(format!(
            "sort-{}-{}.tmp",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p) {
            Ok(f) => {
                let f = ephemeral(f, &p).map_err(from_io)?;
                fs::remove_file(p).map_err(from_io)?;
                break f;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(from_io(e)),
        }
    };
    Ok(file)
}
// One descriptor per sorter. Readers never share a mutable file cursor.
struct SliceReader {
    file: Arc<PageFile>,
    pos: u64,
    end: u64,
}
impl Read for SliceReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[allow(unused_imports)] // carried v42.28 code, kept as delivered
        use std::os::unix::fs::FileExt;
        let n = (self.end - self.pos).min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let got = self.file.read_at(&mut buf[..n], self.pos)?;
        self.pos += got as u64;
        Ok(got)
    }
}
struct Part {
    file: BufReader<SliceReader>,
    left: usize,
}
impl Part {
    fn read(&mut self) -> Result<Option<Pair>> {
        if self.left == 0 {
            return Ok(None);
        }
        let mut header = [0; 12];
        self.file.read_exact(&mut header).map_err(from_io)?;
        let k = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let v = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        if k + v > MAX_ROW {
            return Err(bad());
        }
        let mut buf = vec![0; 8 + k + v];
        buf[..8].copy_from_slice(&header[..8]);
        self.file.read_exact(&mut buf[8..]).map_err(from_io)?;
        if dostoevsky_format::crc32c::checksum(&buf).to_le_bytes() != header[8..] {
            return Err(bad());
        }
        self.left -= 1;
        Ok(Some((buf[8..8 + k].to_vec(), buf[8 + k..].to_vec())))
    }
}
struct Sorter<'a> {
    #[cfg(test)]
    spill_ns: u128,
    root: &'a Path,
    chunk: Vec<Pair>,
    bytes: usize,
    parts: Vec<Part>,
    rows: u64,
}
impl<'a> Sorter<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            #[cfg(test)]
            spill_ns: 0,
            root,
            chunk: vec![],
            bytes: 0,
            parts: vec![],
            rows: 0,
        }
    }
    fn add(&mut self, k: Vec<u8>, v: Vec<u8>) -> Result<()> {
        let size = k.len() + v.len() + 8;
        if size > MAX_ROW {
            return Err(limit());
        }
        if self.bytes + size + 48 > CHUNK {
            self.spill()?
        }
        self.bytes += size + 48;
        self.rows += 1;
        self.chunk.push((k, v));
        Ok(())
    }
    fn spill(&mut self) -> Result<()> {
        if self.chunk.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        let before = Instant::now();
        self.chunk.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let (file, pos) = match self.parts.last() {
            Some(last) => (last.file.get_ref().file.clone(), last.file.get_ref().end),
            None => (Arc::new(scratch(self.root)?), 0),
        };
        let mut w = BufWriter::with_capacity(65536, &*file);
        let left = self.chunk.len();
        let mut b = vec![];
        for (k, v) in self.chunk.drain(..) {
            b.clear();
            write_u32(&mut b, k.len() as u32);
            write_u32(&mut b, v.len() as u32);
            b.extend_from_slice(&k);
            b.extend_from_slice(&v);
            let crc = dostoevsky_format::crc32c::checksum(&b);
            w.write_all(&b[..8])
                .and_then(|_| w.write_all(&crc.to_le_bytes()))
                .and_then(|_| w.write_all(&b[8..]))
                .map_err(from_io)?;
        }
        let mut f = w.into_inner().map_err(|e| from_io(e.into_error()))?;
        let end = f.stream_position().map_err(from_io)?;
        self.parts.push(Part {
            file: BufReader::new(SliceReader { file, pos, end }),
            left,
        });
        #[cfg(test)]
        {
            self.spill_ns += before.elapsed().as_nanos();
        }
        self.bytes = 0;
        Ok(())
    }
    fn publish(mut self, cut: &mut LiveCut, ctx: &Context) -> Result<()> {
        self.spill()?;
        let mut heap = BinaryHeap::new();
        for (i, p) in self.parts.iter_mut().enumerate() {
            if let Some((k, v)) = p.read()? {
                heap.push(Reverse((k, i, v)))
            }
        }
        cut.append_sorted(self.root, self.rows, || {
            ctx.err()?;
            let Some(Reverse((k, i, v))) = heap.pop() else {
                return Ok(None);
            };
            if let Some((next, data)) = self.parts[i].read()? {
                heap.push(Reverse((next, i, data)))
            }
            if heap.peek().is_some_and(|Reverse((key, _, _))| key == &k) {
                return Err(bad());
            }
            Ok(Some((k, v)))
        })
    }
}
// One arena and a compact bucket chain avoid a heap object per distinct token.
// Hashes only select a bucket. Equality always compares the full token.
struct Terms {
    hash: std::collections::hash_map::RandomState,
    heads: Vec<u32>,
    bytes: Vec<u8>,
}
impl Terms {
    fn new(records: usize) -> Self {
        Self {
            hash: Default::default(),
            heads: vec![u32::MAX; records.next_power_of_two()],
            bytes: Vec::new(),
        }
    }
    fn bucket(&self, key: &[u8]) -> usize {
        use std::hash::BuildHasher;
        self.hash.hash_one(key) as usize & (self.heads.len() - 1)
    }
    fn insert(&mut self, key: &[u8], id: u32) -> Result<()> {
        let b = self.bucket(key);
        if self.bytes.len() + 12 + key.len() >= u32::MAX as usize {
            return Err(limit());
        }
        let prev = std::mem::replace(&mut self.heads[b], self.bytes.len() as u32);
        write_u32(&mut self.bytes, prev);
        write_u32(&mut self.bytes, id);
        write_u32(&mut self.bytes, key.len() as u32);
        self.bytes.extend_from_slice(key);
        Ok(())
    }
    fn get(&self, key: &[u8]) -> Option<u32> {
        let mut pos = self.heads[self.bucket(key)];
        while pos != u32::MAX {
            let mut c = Cursor::new(&self.bytes[pos as usize..]);
            pos = c.u32()?;
            let id = c.u32()?;
            let n = c.u32()?;
            if c.take(n as usize)? == key {
                return Some(id);
            }
        }
        None
    }
}
type Changes = BTreeMap<u32, (u64, u64)>;
struct Candidates {
    arena: Vec<u8>,
    refs: Vec<(u32, u32, u64, u64)>,
    state: BTreeMap<String, u64>,
    removed: BTreeSet<u64>,
}
impl Candidates {
    fn push(&mut self, key: &str, order: u64, off: u64) -> Result<()> {
        let i = self.arena.len();
        self.arena.extend_from_slice(key.as_bytes());
        self.refs
            .push((i as u32, self.arena.len().try_into().map_err(|_| limit())?, order, off));
        Ok(())
    }
    fn resolve(mut self, cut: &LiveCut, start: u64, out: &mut Sorter<'_>, changes: &mut Changes) -> Result<Vec<bool>> {
        let mut keep = vec![false; (cut.head.count - start) as usize];
        for s in self.state.keys() {
            if let Some(v) = cut.get(&mask(b's', s.as_bytes()))? {
                self.removed.insert(number(&v)?);
            }
        }
        // Retractions may touch a stream with no assertion in this window.
        let mut membership = store::Membership::new(cut);
        let targets: Vec<_> = self.removed.range(..start).copied().collect();
        for off in targets {
            if let Some(v) = membership.get(off)? {
                let doc = DocRow::decode(&v)?;
                let (_, key, _, _) = producer_parts(&doc.producer).ok_or_else(bad)?;
                self.push(key, 0, off)?;
            }
        }
        drop(membership);
        let arena = &self.arena;
        let key = |(a, b, _, _): (u32, u32, u64, u64)| &arena[a as usize..b as usize];
        self.refs
            .sort_unstable_by(|&a, &b| key(a).cmp(key(b)).then(a.3.cmp(&b.3)));
        let mut lookups: Vec<_> = cut.runs.iter().rev().map(|r| r.ordered()).collect();
        for group in self.refs.chunk_by(|&a, &b| key(a) == key(b)) {
            let k = mask(b'k', key(group[0]));
            let mut old = None;
            for c in &mut lookups {
                old = c.find(&k)?;
                if old.is_some() {
                    break;
                }
            }
            let mut s = LiveCut::decode_stream(old)?;
            let high = group.iter().map(|r| r.2).max().unwrap().max(s.high);
            if high > s.high {
                self.removed.extend(std::mem::take(&mut s.ids));
            }
            s.ids.retain(|off| !self.removed.contains(off));
            for &(_, _, order, off) in group {
                if off >= start && order == high && !self.removed.contains(&off) {
                    keep[(off - start) as usize] = true;
                    s.ids.insert(off);
                }
            }
            check_ties(k.len() - 1, s.ids.len())?;
            let mut v = vec![];
            write_u64(&mut v, high);
            for id in s.ids {
                write_u64(&mut v, id)
            }
            out.add(k, v)?;
        }
        drop(self.refs);
        drop(self.arena);
        drop(lookups);
        let mut membership = store::Membership::new(cut);
        for &off in self.removed.range(..start) {
            let Some(v) = membership.get(off)? else { continue };
            let d = DocRow::decode(&v)?;
            for id in d.terms {
                changes.entry(id).or_default().0 += 1
            }
            if let Some(s) = d.state {
                if !self.state.contains_key(&s) {
                    out.add(mask(b's', s.as_bytes()), vec![])?
                }
            }
            out.add(doc_key(off), vec![])?;
        }
        for (state, off) in self.state {
            let v = if keep[(off - start) as usize] {
                off.to_le_bytes().to_vec()
            } else {
                vec![]
            };
            out.add(mask(b's', state.as_bytes()), v)?;
        }
        Ok(keep)
    }
}
impl LiveCut {
    pub(super) fn backlog(&mut self, w: &SegmentWriter, ctx: &Context, end: u64, chain: [u8; 32]) -> Result<()> {
        self.backlog_part(w, ctx, end, Some(chain))
    }
    pub(super) fn backlog_part(
        &mut self,
        w: &SegmentWriter,
        ctx: &Context,
        end: u64,
        expected: Option<[u8; 32]>,
    ) -> Result<()> {
        #[cfg(test)]
        let begin = Instant::now();
        let start = self.head.count;
        let mut check = Snapshot {
            count: start,
            chain: self.head.chain,
        };
        let mut candidates = Candidates {
            arena: Vec::new(),
            refs: Vec::with_capacity((end - start) as usize),
            state: BTreeMap::new(),
            removed: BTreeSet::new(),
        };
        let read = |pos: u64| {
            w.node.read_batch(
                ctx,
                &Partition::new(TOPIC, 0),
                pos as i64,
                Limits {
                    records: (end - pos).min(4096) as i64,
                    bytes: 16 << 20,
                },
                false,
            )
        };
        while self.head.count < end {
            let page = read(self.head.count)?;
            if page.records.is_empty() {
                return Err(bad());
            }
            for r in &page.records {
                let off = self.head.count;
                let (_, key, hash, order) = producer_parts(&r.id).ok_or_else(bad)?;
                if r.offset != off as i64 || r.key != key {
                    return Err(bad());
                }
                let (_, body) = checked_content(r, hash)?;
                let meta = extract_meta(body);
                if let Some(old) = meta.supersedes_offset.filter(|&x| x < off) {
                    candidates.removed.insert(old);
                }
                if let Some(s) = meta.state_key {
                    if let Some(prev) = candidates.state.insert(s, off) {
                        candidates.removed.insert(prev);
                    }
                }
                candidates.push(key, order, off)?;
                self.head.apply(off, key, &r.id, r.value.get().ok_or_else(bad)?);
            }
        }
        let chain = self.head.chain;
        if expected.is_some_and(|c| c != chain) {
            return Err(bad());
        }
        #[cfg(test)]
        let metadata = begin.elapsed();
        let mut out = Sorter::new(&w.root);
        let mut changes = Changes::new();
        let keep = candidates.resolve(self, start, &mut out, &mut changes)?;
        #[cfg(test)]
        let resolved = begin.elapsed();
        let first = self.last_id;
        let mut dict = Terms::new((end - start) as usize);
        let serial = self.serial.checked_add(1).ok_or_else(limit)?;
        #[cfg(test)]
        let mut cost = [0u128; 5];
        #[cfg(test)]
        let mut distinct = 0usize;
        #[cfg(test)]
        let spill_start = out.spill_ns;
        // The first pass already attested the complete cut. No payload is needed
        // when all assertions lost. Removals and counter settlement still run.
        let any_winner = keep.iter().any(|&x| x);
        while any_winner && check.count < end {
            #[cfg(test)]
            let tick = Instant::now();
            let page = read(check.count)?;
            if page.records.is_empty() {
                return Err(bad());
            }
            #[cfg(test)]
            {
                cost[0] += tick.elapsed().as_nanos();
            }
            let mut winners = Vec::new();
            let mut probes = BTreeSet::new();
            for r in &page.records {
                let off = check.count;
                if r.offset != off as i64 {
                    return Err(bad());
                }
                #[cfg(test)]
                let tick = Instant::now();
                check.apply(off, &r.key, &r.id, r.value.get().ok_or_else(bad)?);
                #[cfg(test)]
                {
                    cost[0] += tick.elapsed().as_nanos();
                }
                if !keep[(off - start) as usize] {
                    continue;
                }
                #[cfg(test)]
                let tick = Instant::now();
                let (path, body) = stored_content(r.value.get().ok_or_else(bad)?).ok_or_else(bad)?;
                let mut terms = Vec::new();
                tokenize_raw(body, |t| {
                    let t = t.to_ascii_lowercase();
                    if dict.get(&t).is_none() {
                        probes.insert(t.clone());
                    }
                    terms.push(t)
                });
                #[cfg(test)]
                {
                    cost[1] += tick.elapsed().as_nanos();
                }
                winners.push((off, r, path, extract_meta(body).state_key, terms));
            }
            #[cfg(test)]
            let tick = Instant::now();
            #[cfg(test)]
            {
                distinct += probes.len();
            }
            #[cfg(test)]
            let sp = out.spill_ns;
            let mut known = self.resolve(probes.iter().map(|t| mask(b't', t)))?;
            for term in probes {
                let k = mask(b't', &term);
                let id = if let Some(v) = known.remove(&k) {
                    u32::from_le_bytes(v.try_into().map_err(|_| bad())?)
                } else {
                    self.last_id = self.last_id.checked_add(1).ok_or_else(limit)?;
                    out.add(k, self.last_id.to_le_bytes().to_vec())?;
                    self.last_id
                };
                dict.insert(&term, id)?;
            }
            #[cfg(test)]
            {
                cost[2] += tick.elapsed().as_nanos() - (out.spill_ns - sp);
            }
            #[cfg(test)]
            let tick = Instant::now();
            #[cfg(test)]
            let sp = out.spill_ns;
            let mut lists: HashMap<u32, Vec<u8>> = HashMap::new();
            for (off, r, path, state, tokens) in winners {
                #[cfg(test)]
                let ids = Instant::now();
                let mut terms: Vec<_> = tokens
                    .iter()
                    .map(|t| dict.get(t).ok_or_else(bad))
                    .collect::<Result<_>>()?;
                #[cfg(test)]
                {
                    cost[4] += ids.elapsed().as_nanos();
                }
                terms.sort_unstable();
                terms.dedup();
                for &id in &terms {
                    changes.entry(id).or_default().1 += 1;
                    let list = lists.entry(id).or_default();
                    write_u64(list, off);
                    if list.len() == postings::PER_BLOCK as usize * 8 {
                        flush(id, serial, std::mem::take(list), &mut out)?
                    }
                }
                out.add(
                    doc_key(off),
                    DocRow {
                        producer: r.id.clone(),
                        path: path.into(),
                        state,
                        terms,
                    }
                    .encode(),
                )?;
            }
            for (id, b) in lists {
                if !b.is_empty() {
                    flush(id, serial, b, &mut out)?
                }
            }
            #[cfg(test)]
            {
                cost[3] += tick.elapsed().as_nanos() - (out.spill_ns - sp);
            }
        }
        #[cfg(test)]
        if end - start >= 65537 {
            let spill = out.spill_ns - spill_start;
            eprintln!("winner_ns read_chain={} normalize_collect={} dictionary_rows={} encode_postings={} sort_io={} survivors={} distinct={} allocated={}",cost[0],cost[1],cost[2]+cost[4],cost[3]-cost[4],spill,keep.iter().filter(|&&x|x).count(),distinct,self.last_id-first);
        }
        drop(dict);
        if any_winner && check.chain != chain {
            return Err(bad());
        }
        #[cfg(test)]
        let winners = begin.elapsed();
        self.settle(first, changes, |k, v| out.add(k, v))?;
        #[cfg(test)]
        let counted = begin.elapsed();
        out.publish(self, ctx)?;
        #[cfg(test)]
        if std::env::var_os("DELTA_WHOLE").is_some() || std::env::var_os("DELTA_WAVE_KEYS").is_some() {
            eprintln!("metadata={metadata:?} resolve={:?} winners_and_spills={:?} counters_and_spills={:?} final_merge_write={:?}",resolved-metadata,winners-resolved,counted-winners,begin.elapsed()-counted);
        }
        Ok(())
    }
}
fn flush(id: u32, serial: u64, data: Vec<u8>, out: &mut Sorter<'_>) -> Result<()> {
    out.add(postings::block(id, serial, number(&data[..8])?), data)
}

// Split one verified seed into R overlapping runs. Keep postings ordered by
// their first offset. Each logical row occurs once across the R files.
#[cfg(test)]
pub(super) fn split(seed: &LiveCut, w: &SegmentWriter, ctx: &Context, n: usize) -> Result<LiveCut> {
    let mut base = seed.fork();
    base.runs.clear();
    base.serial = 1000 * n as u64;
    let mut parts: Vec<_> = (0..n).map(|_| Sorter::new(&w.root)).collect();
    let mut scan = seed.runs[0].scan(&[]);
    while let Some((k, v)) = scan.read()? {
        let i = match k[0] {
            b'p' => number(&v[..8])? as usize * n / seed.head.count as usize,
            b'd' => u64::from_be_bytes(k[1..].try_into().unwrap()) as usize * n / seed.head.count as usize,
            _ => dostoevsky_format::crc32c::checksum(&k) as usize % n,
        };
        parts[i].add(k, v)?;
        if parts[i].bytes >= CHUNK / n {
            parts[i].spill()?
        }
    }
    for part in parts {
        part.publish(&mut base, ctx)?
    }
    Ok(base)
}
