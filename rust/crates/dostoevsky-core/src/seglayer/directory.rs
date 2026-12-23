//! CRC-framed hash routing. Only the owner manifest can publish a durable run.
mod checkpoint;
use super::*;
use std::io::{BufWriter, Write};

const PAGE: usize = 4096;
const ROWS: usize = PAGE / 16 - 1;
const FAN: usize = 4;
const FILTER_LIMIT: usize = 24 << 20;
type Row = (u64, u64);

#[derive(Debug)]
enum RouteFile {
    Open(File),
    Paged(std::path::PathBuf, u64, u64, u64),
}
impl RouteFile {
    fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Open(f) => Self::Open(f.try_clone()?),
            Self::Paged(p, d, i, n) => Self::Paged(p.clone(), *d, *i, *n),
        })
    }
    fn read_exact_at(&self, b: &mut [u8], at: u64) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        match self {
            Self::Open(f) => f.read_exact_at(b, at),
            Self::Paged(p, d, i, n) => {
                let f = File::open(p)?;
                let m = f.metadata()?;
                if (m.dev(), m.ino(), m.len()) != (*d, *i, *n) {
                    return Err(io::Error::other("changed route checkpoint"));
                }
                f.read_exact_at(b, at)
            }
        }
    }
    #[cfg(test)]
    fn write_all_at(&self, b: &[u8], at: u64) -> io::Result<()> {
        let Self::Open(f) = self else { unreachable!() };
        f.write_all_at(b, at)
    }
}
#[derive(Debug)]
struct Run {
    saved: Option<checkpoint::Saved>,
    file: RouteFile,
    fences: Vec<u64>,
    bloom: Vec<u64>,
    paged: Option<checkpoint::Paged>,
    absent: Vec<u64>,
    rows: usize,
    level: usize,
}
fn bits(hash: u64) -> u64 {
    let x = mix_filter_hash(hash);
    (0..5).fold(0, |v, i| v | 1 << ((x >> (6 * i)) & 63))
}
fn word(hash: u64, n: usize) -> usize {
    ((hash as u128 * n as u128) >> 64) as usize
}
fn row(page: &[u8], i: usize) -> Row {
    let r = &page[i * 16..];
    (
        u64::from_le_bytes(r[..8].try_into().unwrap()),
        u64::from_le_bytes(r[8..16].try_into().unwrap()),
    )
}
impl Run {
    fn build(dir: &Path, level: usize, rows: usize, mut next: impl FnMut() -> io::Result<Row>) -> io::Result<Self> {
        let path = dir.join(format!(
            ".route-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .mode(0o600)
            .open(&path)?;
        std::fs::remove_file(path)?;
        let mut out = BufWriter::with_capacity(65536, &file);
        let mut fences = Vec::with_capacity(rows.div_ceil(ROWS));
        let mut bloom = vec![0; rows.div_ceil(8).min(FILTER_LIMIT / 8)];
        for start in (0..rows).step_by(ROWS) {
            let mut page = [0; PAGE];
            let mut last = 0;
            for i in 0..ROWS.min(rows - start) {
                let (h, s) = next()?;
                let w = word(h, bloom.len());
                bloom[w] |= bits(h);
                page[16 * i..16 * i + 8].copy_from_slice(&h.to_le_bytes());
                page[16 * i + 8..16 * i + 16].copy_from_slice(&s.to_le_bytes());
                last = h;
            }
            page[PAGE - 16..PAGE - 8].copy_from_slice(&(start as u64).to_le_bytes());
            let crc = crc32c::checksum(&page[..PAGE - 4]);
            page[PAGE - 4..].copy_from_slice(&crc.to_le_bytes());
            out.write_all(&page)?;
            fences.push(last);
        }
        out.flush()?;
        drop(out);
        Ok(Self {
            saved: None,
            paged: None,
            file: RouteFile::Open(file),
            fences,
            bloom,
            absent: Vec::new(),
            rows,
            level,
        })
    }
    fn page(&self, p: usize, buf: &mut [u8; PAGE]) -> io::Result<()> {
        self.file.read_exact_at(buf, (p * PAGE) as u64)?;
        Self::check_page(p, buf)
    }
    fn check_page(p: usize, buf: &[u8; PAGE]) -> io::Result<()> {
        if crc32c::checksum(&buf[..PAGE - 4]) != le32(&buf[PAGE - 4..])
            || buf[PAGE - 16..PAGE - 8] != ((p * ROWS) as u64).to_le_bytes()
        {
            return Err(io::Error::other("damaged ID directory"));
        }
        Ok(())
    }
    // Memoize only complete negative proofs for this immutable run. A
    // candidate always follows normal collision and payload validation.
    fn group_probes(&mut self, sorted: &[u64]) -> io::Result<()> {
        let mut page = [0; PAGE];
        let mut loaded = usize::MAX;
        self.absent.clear();
        for &h in sorted {
            let p = self.fences.partition_point(|&v| v < h);
            if p == self.fences.len() {
                self.absent.push(h);
                continue;
            }
            if loaded != p {
                self.page(p, &mut page)?;
                loaded = p;
            }
            let n = ROWS.min(self.rows - p * ROWS);
            if page[..n * 16].chunks_exact(16).all(|v| row(v, 0).0 != h) {
                self.absent.push(h)
            }
        }
        Ok(())
    }
    fn filter_bytes(&self) -> usize {
        self.paged.as_ref().map_or(self.bloom.len() * 8, |p| p.words * 8)
    }
    fn admit(&mut self, budget: &mut usize) {
        if self.filter_bytes() > *budget {
            self.paged = None;
            self.bloom = Vec::new()
        }
        *budget -= self.filter_bytes();
    }
    fn lookup(&self, h: u64, out: &mut Vec<u64>) -> io::Result<()> {
        if let Some(p) = &self.paged {
            if !p.maybe(&self.file, h)? {
                return Ok(());
            }
        }
        if self.filter_bytes() == 0 && self.absent.binary_search(&h).is_ok() {
            return Ok(());
        }
        if !self.bloom.is_empty() && self.bloom[word(h, self.bloom.len())] & bits(h) != bits(h) {
            return Ok(());
        }
        let mut p = self.fences.partition_point(|&v| v < h);
        while p < self.fences.len() {
            let mut b = [0; PAGE];
            self.page(p, &mut b)?;
            for i in 0..ROWS.min(self.rows - p * ROWS) {
                let (key, id) = row(&b, i);
                if key > h {
                    return Ok(());
                }
                if key == h {
                    out.push(id)
                }
            }
            if self.fences[p] > h {
                break;
            }
            p += 1;
        }
        Ok(())
    }
    fn merge(dir: &Path, runs: &[&Self]) -> io::Result<Self> {
        let width = 1;
        #[cfg(feature = "codec-probe")]
        let width = if std::env::var_os("ROUTE64").is_some() {
            16
        } else {
            width
        };
        Self::merge_pages(dir, runs, width)
    }
    fn merge_pages(dir: &Path, runs: &[&Self], width: usize) -> io::Result<Self> {
        let mut pos = [0usize; FAN];
        let mut pages = vec![vec![[0; PAGE]; width]; FAN];
        let refill = |i: usize, first: usize, buf: &mut [[u8; PAGE]]| -> io::Result<()> {
            let take = width.min(runs[i].rows.div_ceil(ROWS) - first);
            let batch = &mut buf[..take];
            runs[i]
                .file
                .read_exact_at(batch.as_flattened_mut(), (first * PAGE) as u64)?;
            for (j, page) in batch.iter().enumerate() {
                Self::check_page(first + j, page)?;
            }
            Ok(())
        };
        for (i, r) in runs.iter().enumerate() {
            if r.rows > 0 {
                refill(i, 0, &mut pages[i])?;
            }
        }
        Self::build(dir, runs[0].level + 1, runs.iter().map(|r| r.rows).sum(), || {
            let (v, i) = runs
                .iter()
                .enumerate()
                .filter(|(i, r)| pos[*i] < r.rows)
                .map(|(i, _)| (row(&pages[i][pos[i] / ROWS % width], pos[i] % ROWS), i))
                .min()
                .unwrap();
            pos[i] += 1;
            if pos[i] < runs[i].rows && pos[i].is_multiple_of(ROWS * width) {
                refill(i, pos[i] / ROWS, &mut pages[i])?
            }
            Ok(v)
        })
    }
}
#[derive(Default, Debug)]
pub(super) struct Directory {
    runs: Vec<Run>,
    covered: usize,
    background: bool,
    pending: Option<(usize, std::thread::JoinHandle<io::Result<Run>>)>,
}
impl Drop for Directory {
    fn drop(&mut self) {
        if let Some((_, j)) = self.pending.take() {
            let _ = j.join();
        }
    }
}
impl Directory {
    fn finish(&mut self, block: bool) -> io::Result<()> {
        if !block && !self.pending.as_ref().is_some_and(|(_, j)| j.is_finished()) {
            return Ok(());
        }
        if let Some((i, j)) = self.pending.take() {
            let merged = j.join().map_err(|_| io::Error::other("route worker panicked"))??;
            self.runs.splice(i..i + FAN, [merged]);
            let mut budget = FILTER_LIMIT;
            for r in self.runs.iter_mut().rev() {
                r.admit(&mut budget)
            }
        }
        Ok(())
    }
    fn schedule(&mut self, dir: &Path, start: usize) -> io::Result<()> {
        let mut copies = Vec::new();
        for r in &self.runs[start..start + FAN] {
            copies.push(Run {
                file: r.file.try_clone()?,
                rows: r.rows,
                level: r.level,
                saved: None,
                paged: None,
                fences: vec![],
                bloom: vec![],
                absent: vec![],
            });
        }
        let path = dir.to_owned();
        let j = std::thread::Builder::new().name("route-carry".into()).spawn(move || {
            let refs: Vec<_> = copies.iter().collect();
            let out = Run::merge(&path, &refs)?;
            if refs.iter().any(|r| r.level != out.level - 1) {
                return Err(io::Error::other("invalid carry"));
            }

            Ok(out)
        })?;
        self.pending = Some((start, j));
        Ok(())
    }
    fn add(&mut self, dir: &Path, id: u64, x: &SegIndex) -> io::Result<()> {
        self.finish(false)?;
        let mut hashes = Vec::with_capacity(x.ids.len());
        x.ids.each(|h, _| hashes.push(mix_filter_hash(h)));
        hashes.sort_unstable();
        hashes.dedup();
        let mut it = hashes.into_iter();
        let mut run = Run::build(dir, 0, it.len(), || Ok((it.next().unwrap(), id)))?;
        let mut n = self.runs.len();
        let mut defer = false;
        while n >= FAN - 1 && self.runs[n - (FAN - 1)].level == run.level {
            let start = n - (FAN - 1);
            // Retain the old coverage until every merge succeeds.
            if self.pending.as_ref().is_some_and(|(i, _)| start < i + FAN) {
                self.finish(true)?;
                n -= FAN - 1;
                continue;
            }
            if self.background
                && run.level >= 2
                && self.pending.is_none()
                && (start == 0 || self.runs[start - 1].level != run.level + 1)
            {
                defer = true;
                break;
            }
            let group: Vec<_> = self.runs[start..n].iter().chain([&run]).collect();
            #[cfg(feature = "codec-probe")]
            let begin = std::time::Instant::now();
            run = Run::merge(dir, &group)?;
            #[cfg(feature = "codec-probe")]
            {
                let (t, max, rows) = crate::sync::ROUTE_NS.get();
                let dt = begin.elapsed().as_nanos() as u64;
                crate::sync::ROUTE_NS.set((t + dt, max.max(dt), rows.max(run.rows as u64)));
            }
            n = start;
        }
        self.runs.truncate(n);
        self.runs.push(run);
        self.covered += 1;
        if defer {
            self.schedule(dir, self.runs.len() - FAN)?;
        }
        let mut budget = FILTER_LIMIT;
        for r in self.runs.iter_mut().rev() {
            r.admit(&mut budget);
        }
        Ok(())
    }
}
impl SegLog {
    // Restrict speculative I/O to published runs without a resident filter.
    // A later roll adds a fresh run, and every merge discards the input memos.
    pub(crate) fn group_ids<'a>(
        &mut self,
        ids: impl Iterator<Item = (crate::logstate::Partition, &'a [u8])>,
    ) -> Result<()> {
        if !self.directory.runs.iter().any(|r| r.rows > 0 && r.filter_bytes() == 0) {
            return Ok(());
        }
        let mut keys: Vec<_> = ids
            .take(1024)
            .filter_map(|(key, id)| self.state.pid(&key).map(|pid| mix_filter_hash(id_hash(pid, id))))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for run in &mut self.directory.runs {
            if run.rows > 0 && run.filter_bytes() == 0 {
                run.group_probes(&keys)?
            }
        }
        Ok(())
    }
    fn extend_directory(&mut self) -> Result<()> {
        while self.directory.covered < self.ids.len() {
            let id = self.ids[self.directory.covered];
            let x = self.sealed_index(id)?;
            self.directory.add(&self.dir, id, &x)?;
        }
        Ok(())
    }
    pub(super) fn candidates(&mut self, h: u64) -> Result<Vec<u64>> {
        self.extend_directory()?;
        let mut out = Vec::new();
        for r in &self.directory.runs {
            r.lookup(h, &mut out)?
        }
        out.sort_unstable_by(|a, b| b.cmp(a));
        Ok(out)
    }
}

#[test]
fn equal_hashes_span_pages_and_damage_fails_closed() {
    let mut i = 0;
    let mut run = Run::build(&std::env::temp_dir(), 0, ROWS + 2, || {
        i += 1;
        Ok((7, i))
    })
    .unwrap();
    run.bloom.clear();
    run.group_probes(&[1, 7, 9]).unwrap();
    assert_eq!(run.absent, [1, 9]);
    let mut segments = vec![];
    run.lookup(7, &mut segments).unwrap();
    assert_eq!(segments, (1..=ROWS as u64 + 2).collect::<Vec<_>>());
    run.file.write_all_at(&[8], 0).unwrap();
    assert!(run.lookup(7, &mut segments).is_err());
}

#[test]
fn background_carry_preserves_suffix() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("d-route-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut d = Directory::default();
    for i in 0..4u64 {
        d.runs.push(Run::build(&dir, 2, 1, || Ok((i, i + 1)))?);
    }
    d.schedule(&dir, 0)?;
    d.runs.push(Run::build(&dir, 0, 1, || Ok((4, 5)))?);
    for merged in [false, true] {
        if merged {
            d.finish(true)?;
            assert_eq!(d.runs.len(), 2);
        }
        for i in 0..5u64 {
            let mut out = vec![];
            for r in &d.runs {
                r.lookup(i, &mut out)?;
            }
            assert_eq!(out, [i + 1]);
        }
    }
    drop(d);
    std::fs::remove_dir_all(dir)
}

#[test]
fn route_blocks_check_every_page() -> io::Result<()> {
    let dir = std::env::temp_dir();
    let mut i = 0;
    let r = Run::build(&dir, 0, ROWS * 17 + 5, || {
        i += 1;
        Ok((i, 42))
    })?;
    let big = Run::merge_pages(&dir, &[&r], 16)?;
    let small = Run::merge_pages(&dir, &[&r], 1)?;
    assert_eq!(big.fences, small.fences);
    for j in 0..big.fences.len() {
        let (mut a, mut b) = ([0; PAGE], [0; PAGE]);
        big.page(j, &mut a)?;
        small.page(j, &mut b)?;
        assert_eq!(a, b);
    }
    r.file.write_all_at(&[0xff; 8], (PAGE * 15) as u64)?;
    assert!(Run::merge_pages(&dir, &[&r], 16).is_err());
    Ok(())
}
