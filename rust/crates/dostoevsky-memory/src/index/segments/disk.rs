//! Fixed 4 KiB checksummed frames. The manifest repeats each run footer,
//! binding file length, cut, directory size and minimum key to publication.
pub(super) mod merge;
const WIDE: &[u8] = b"DMRUN006";
const FAST: &[u8] = b"DMRUN005";
const COMPRESSED: &[u8] = b"DMRUN004";
#[cfg(feature = "index-codecs")]
mod frames;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
#[derive(Default)]
pub(super) struct Stats {
    #[cfg(feature = "index-codecs")]
    pub(super) codec: std::sync::atomic::AtomicU8,
    pub(super) last_checkpoint: AtomicU64,
    bytes: [AtomicU64; 3],
    pub(super) recovery: Mutex<Recovery>,
}
impl Stats {
    pub fn bytes(&self) -> [u64; 3] {
        std::array::from_fn(|i| self.bytes[i].load(Relaxed))
    }
}
const PACKED: &[u8] = b"DMRUN003";
fn var(out: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7
    }
    out.push(n as u8)
}
fn decode(mut byte: impl FnMut() -> Result<u8>) -> Result<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let b = byte()?;
        if shift == 63 && b > 1 {
            return Err(bad());
        }
        v |= ((b & 127) as u64) << shift;
        if b < 128 {
            return Ok(v);
        }
    }
    Err(bad())
}
fn number(c: &mut Cursor<'_>) -> Result<u64> {
    decode(|| c.u8().ok_or_else(bad))
}
fn string(c: &mut Cursor<'_>) -> Result<String> {
    let n = number(c)? as usize;
    String::from_utf8(c.take(n).ok_or_else(bad)?.to_vec()).map_err(|_| bad())
}
fn pack(out: &mut Vec<u8>, s: &str) {
    var(out, s.len() as u64);
    out.extend(s.as_bytes())
}
const SORTED: &[u8] = b"DMRUN002";
use dostoevsky_format::crc32c::checksum;
use std::{
    io::BufWriter,
    os::unix::fs::{FileExt, MetadataExt},
};

const PAGE: usize = 4096;
const DATA: usize = PAGE - 16;
const MAGIC: &[u8] = b"DMRUN001";
const MAX_MANIFEST: u64 = 16 << 20;
fn bad() -> Error {
    invalid("invalid memory run or checksum")
}
pub(super) fn finish(b: &mut Vec<u8>) {
    write_u32(b, checksum(b))
}
pub(super) fn check(b: &[u8]) -> Result<&[u8]> {
    let (data, crc) = b.split_at(b.len().checked_sub(4).ok_or_else(bad)?);
    if checksum(data).to_le_bytes() != crc {
        return Err(bad());
    }
    Ok(data)
}
fn bucket(k: &[u8], n: usize) -> usize {
    ((checksum(k) as u64 * n as u64) >> 32) as usize
}
pub(super) fn identity(root: &Path) -> Result<Vec<u8>> {
    #[cfg(feature = "experimental-v42")]
    if pages::protected(root) {
        return Ok([MAGIC, &pages::sdk_identity26(root).map_err(from_io)?].concat());
    }
    let m = fs::metadata(root.join("../../journal.v1")).map_err(from_io)?;
    let mut b = MAGIC.to_vec();
    write_u64(&mut b, m.dev());
    write_u64(&mut b, m.ino());
    Ok(b)
}
fn name(root: &Path, start: u64) -> PathBuf {
    root.join(format!("{start:016x}.run"))
}
pub(super) fn path(root: &Path, start: u64, end: u64, level: u8) -> PathBuf {
    if level == 0 {
        name(root, start)
    } else {
        root.join(format!("{start:016x}-{end:016x}-{level}.run"))
    }
}
pub(super) fn publish(
    root: &Path,
    path: &Path,
    write: impl FnOnce(&mut BufWriter<PageFile>) -> std::io::Result<()>,
) -> Result<()> {
    let temp = path.with_extension("staging");
    let mut out = BufWriter::with_capacity(128 << 10, staged(&temp, path).map_err(from_io)?);
    write(&mut out).map_err(from_io)?;
    out.flush().map_err(from_io)?;
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    let tick = std::time::Instant::now();
    out.get_ref().sync_all().map_err(from_io)?;
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    LIVE_SYNC.with(|c| {
        if let Some(v) = c.get() {
            c.set(Some(v + tick.elapsed().as_nanos() as u64))
        }
    });
    fs::rename(temp, path).map_err(from_io)?;
    File::open(root).and_then(|f| f.sync_all()).map_err(from_io)
}

pub(super) type Cache = Arc<Mutex<HashMap<usize, (u64, u64, u32, Arc<Vec<u8>>)>>>;
pub(super) struct Run {
    file: Input,
    pub(super) start: u64,
    pub end: u64,
    pub(super) chain: [u8; 32],
    len: usize,
    buckets: usize,
    pub min: String,
    pub groups: Vec<(u32, String)>,
    pub(super) level: u8,
    sorted: bool,
    packed: bool,
    wide: bool,
    #[cfg(feature = "index-codecs")]
    lz4: bool,
    #[cfg(feature = "index-codecs")]
    directory: Option<u64>,
    pub has_masks: bool,
    pub footer: Vec<u8>,
    cache: Cache,
}

pub(super) struct Hint {
    pub(super) key: String,
    offset: u64,
    order: u64,
    at: usize,
    len: usize,
}
impl Run {
    fn open(root: &Path, start: u64, footer: Vec<u8>, cache: Cache) -> Result<Self> {
        Self::open_source(root, start, footer, cache, &Source::default())
    }
    fn open_source(root: &Path, start: u64, footer: Vec<u8>, cache: Cache, source: &Source<'_>) -> Result<Self> {
        let mut c = Cursor::new(check(&footer)?);
        let magic = c.take(8);
        let wide = magic == Some(WIDE);
        let codec = if wide {
            c.u8().filter(|n| *n <= 2).ok_or_else(bad)?
        } else {
            0
        };
        let compressed = magic == Some(COMPRESSED) || magic == Some(FAST) || codec != 0;
        if compressed && !cfg!(feature = "index-codecs") {
            return Err(invalid("run requires index-codecs"));
        }
        let packed = magic == Some(PACKED) || compressed || wide;
        let sorted = packed || magic == Some(SORTED);
        if (!sorted && magic != Some(MAGIC)) || c.u64() != Some(start) {
            return Err(bad());
        }
        let end = c.u64().ok_or_else(bad)?;
        let chain = c.take(32).ok_or_else(bad)?.try_into().unwrap();
        let len = if wide {
            usize::try_from(c.u64().ok_or_else(bad)?).map_err(|_| bad())?
        } else {
            c.u32().ok_or_else(bad)? as usize
        };
        let buckets = c.u32().ok_or_else(bad)? as usize;
        let min = c.str().ok_or_else(bad)?;
        let has_masks = c.u8().ok_or_else(bad)? != 0;
        let mut groups = vec![];
        let mut level = 0;
        if sorted {
            level = c.u8().ok_or_else(bad)?;
            while c.pos + 4 < footer.len() {
                let id = c.u32().ok_or_else(bad)?;
                if id == 0 || groups.last().is_some_and(|(last, _)| *last >= id) {
                    return Err(bad());
                }
                groups.push((id, c.str().ok_or_else(bad)?));
            }
            if groups.last().map(|g| g.0 as u64) != end.checked_sub(start) {
                return Err(bad());
            }
        } else if end > start {
            groups.push(((end - start) as u32, min.clone()))
        }
        if c.pos + 4 != footer.len()
            || end <= start
            || end > i64::MAX as u64
            || buckets == 0
            || (!sorted && len > 128 << 20)
            || end - start > len as u64 / 4
            || len > usize::MAX / 2
            || len.div_ceil(DATA) > u32::MAX as usize
            || end - start > u32::MAX as u64
            || (if wide { 8u64 } else { 4 }) * (buckets as u64 + 2 + (end - start).min(u32::MAX as u64)) > len as u64
        {
            return Err(bad());
        }
        let file = source.table(&path(root, start, end, level), &footer)?;
        let off = if compressed {
            file.byte_len()
                .map_err(from_io)?
                .checked_sub(footer.len() as u64)
                .ok_or_else(bad)?
        } else {
            (len.div_ceil(DATA) * PAGE) as u64
        };
        #[cfg(feature = "index-codecs")]
        let directory = if compressed {
            if level == 0 {
                return Err(bad());
            }
            Some(
                off.checked_sub((if wide { 8 } else { 6 }) * len.div_ceil(DATA) as u64)
                    .ok_or_else(bad)?,
            )
        } else {
            None
        };
        if file.byte_len().map_err(from_io)? != off + footer.len() as u64 {
            return Err(bad());
        }
        // In a lazy bundle the authenticated MANIFEST already contains the
        // exact footer. Export and verify_all compare the redundant copy too.
        if !source.defer && !source.lazy_native() {
            let mut b = vec![0; footer.len()];
            file.read_exact_at(&mut b, off).map_err(from_io)?;
            if b != footer {
                return Err(bad());
            }
        }
        Ok(Self {
            file,
            start,
            end,
            chain,
            len,
            buckets,
            min,
            groups,
            level,
            sorted,
            packed,
            wide,
            #[cfg(feature = "index-codecs")]
            lz4: if wide {
                codec == 2
            } else {
                level == 1 || magic == Some(FAST)
            },
            #[cfg(feature = "index-codecs")]
            directory,
            has_masks,
            footer,
            cache,
        })
    }
    fn frame(&self, i: u32) -> Result<Vec<u8>> {
        #[cfg(all(feature = "codec-probe", feature = "index-codecs"))]
        let tier = (self.level as usize).min(2);
        #[cfg(all(feature = "codec-probe", feature = "index-codecs"))]
        let _page = dostoevsky_core::seglayer::probe::timer(1 + tier);
        #[cfg(all(feature = "codec-probe", feature = "index-codecs"))]
        dostoevsky_core::seglayer::probe::add(4 + tier, 1);
        let mut b = vec![0; PAGE];
        #[cfg(feature = "index-codecs")]
        let decoded = if let Some(dir) = self.directory {
            frames::decode(self, dir, i, &mut b)?;
            true
        } else {
            false
        };
        #[cfg(not(feature = "index-codecs"))]
        let decoded = false;
        if !decoded {
            self.file
                .read_exact_at(&mut b, i as u64 * PAGE as u64)
                .map_err(from_io)?;
        }
        check(&b)?;
        if b[..8] != self.start.to_le_bytes() || b[8..12] != i.to_le_bytes() {
            return Err(bad());
        }
        Ok(b)
    }
    fn read(&self, mut pos: usize, n: usize) -> Result<Vec<u8>> {
        if pos > self.len || n > self.len - pos {
            return Err(bad());
        }
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let i = (pos / DATA) as u32;
            let slot = (self.start.wrapping_mul(11400714819323198485).rotate_left(11) ^ u64::from(i)) as usize % 2048;
            let hit = self
                .cache
                .lock()
                .unwrap()
                .get(&slot)
                .filter(|(s, e, j, _)| *s == self.start && *e == self.end && *j == i)
                .map(|(_, _, _, b)| b.clone());
            let b = if let Some(b) = hit {
                b
            } else {
                let b = Arc::new(self.frame(i)?);
                self.cache
                    .lock()
                    .unwrap()
                    .insert(slot, (self.start, self.end, i, b.clone()));
                b
            };
            let off = pos % DATA;
            let m = (DATA - off).min(n - out.len());
            out.extend_from_slice(&b[12 + off..12 + off + m]);
            pos += m;
        }
        Ok(out)
    }
    fn width(&self) -> usize {
        if self.wide {
            8
        } else {
            4
        }
    }
    fn address(&self, c: &mut Cursor<'_>) -> Result<usize> {
        if self.wide {
            usize::try_from(c.u64().ok_or_else(bad)?).map_err(|_| bad())
        } else {
            Ok(c.u32().ok_or_else(bad)? as usize)
        }
    }
    fn entry(&self, i: usize) -> Result<Vec<u8>> {
        let span = self.read(self.width() * i, self.width() * 2)?;
        let mut c = Cursor::new(&span);
        let a = self.address(&mut c)?;
        let b = self.address(&mut c)?;
        self.read(a, b.checked_sub(a).ok_or_else(bad)?)
    }
    fn span(&self, key: &[u8]) -> Result<(usize, usize)> {
        let slot = if self.sorted {
            bucket(key, self.buckets)
        } else {
            checksum(key) as usize % self.buckets
        };
        let span = {
            io_class!(if key.first() == Some(&0) { 7 } else { 2 });
            self.read(self.width() * slot, self.width() * 2)?
        };
        let mut addr = Cursor::new(&span);
        let at = self.address(&mut addr)?;
        let end = self.address(&mut addr)?;
        if end > self.len || end < at {
            return Err(bad());
        }
        Ok((at, end))
    }
    // Encoded bucket length estimates selectivity. Collisions affect cost only.
    pub(super) fn conjunction(&self, terms: &[String]) -> Result<Vec<u32>> {
        let mut plan = Vec::with_capacity(terms.len());
        for t in terms {
            let (a, b) = self.span(t.as_bytes())?;
            if a == b {
                return Ok(vec![]);
            }
            plan.push((b - a, t.as_bytes()));
        }
        plan.sort_by_key(|x| x.0);
        let mut ids = self.postings(plan[0].1)?;
        for (_, term) in plan.into_iter().skip(1) {
            let Some(&last) = ids.last() else { break };
            let (mut i, mut n) = (0, 0);
            self.ranked_until(term, Some(last), |id, _| {
                while i < ids.len() && ids[i] < id {
                    i += 1
                }
                if ids.get(i) == Some(&id) {
                    ids[n] = id;
                    n += 1;
                    i += 1
                }
                Ok(i < ids.len())
            })?;
            ids.truncate(n);
        }
        Ok(ids)
    }
    fn chunks(&self, key: &[u8], upper: Option<u32>, mut visit: impl FnMut(&[u8]) -> Result<u32>) -> Result<()> {
        let mut skip = 0;
        let first_id = |b: &[u8]| -> Result<u64> { Ok(number(&mut Cursor::new(b))? >> u32::from(self.wide)) };
        let (mut at, end) = self.span(key)?;
        // Skip unrelated payloads in large buckets. At most one original
        // leaf's postings are buffered, even for a corpus-wide term.
        if self.packed && end - at > DATA * 4 {
            while at < end {
                let header = self.read(at, 20.min(end - at))?;
                let n = usize::try_from(number(&mut Cursor::new(&header))?).map_err(|_| bad())?;
                let b = self.read(at, (end - at).min(n.checked_add(20).ok_or_else(bad)?))?;
                let mut c = Cursor::new(&b);
                number(&mut c)?;
                let k = c.take(n).ok_or_else(bad)?;
                let len = usize::try_from(number(&mut c)?).map_err(|_| bad())?;
                at += c.pos;
                if len > end - at {
                    return Err(bad());
                }
                if k == key && (skip == 0 || first_id(&self.read(at, len.min(10))?)? >= u64::from(skip)) {
                    skip = visit(&self.read(at, len)?)?;
                }
                if skip > 0 && (self.groups.len() == 1 || upper.is_some_and(|last| skip > last)) {
                    return Ok(());
                }
                at += len;
            }
            return Ok(());
        }
        let b = self.read(at, end - at)?;
        let mut c = Cursor::new(&b);
        while c.pos < b.len() {
            let n = if self.packed {
                number(&mut c)? as usize
            } else {
                c.u32().ok_or_else(bad)? as usize
            };
            let k = c.take(n).ok_or_else(bad)?;
            let len = if self.packed {
                number(&mut c)? as usize
            } else {
                c.u32().ok_or_else(bad)? as usize
            };
            let bytes = c.take(len).ok_or_else(bad)?;
            if k == key && (skip == 0 || first_id(bytes)? >= u64::from(skip)) {
                skip = visit(bytes)?;
            }
        }
        Ok(())
    }
    // Each packed entry is one locally sorted leaf. Merging translates
    // only the first delta and never combines leaves. Stop inside one leaf
    // without dropping later leaves that might have a smaller lexical key.
    pub(super) fn visit_term(&self, key: &[u8], mut visit: impl FnMut(u32) -> Result<bool>) -> Result<()> {
        self.ranked(key, |id, _| visit(id))
    }
    pub(super) fn ranked(&self, key: &[u8], visit: impl FnMut(u32, Option<Hint>) -> Result<bool>) -> Result<()> {
        self.ranked_until(key, None, visit)
    }
    fn ranked_until(
        &self,
        key: &[u8],
        upper: Option<u32>,
        mut visit: impl FnMut(u32, Option<Hint>) -> Result<bool>,
    ) -> Result<()> {
        self.chunks(key, upper, |bytes| {
            let mut d = Cursor::new(bytes);
            let mut id = 0u64;
            let mut inline = false;
            while d.pos < bytes.len() {
                let first = d.pos == 0;
                let mut delta = number(&mut d)?;
                if first && self.wide {
                    inline = delta & 1 != 0;
                    delta >>= 1;
                }
                id = id.checked_add(delta).ok_or_else(bad)?;
                if id >= self.end - self.start {
                    return Err(bad());
                }
                let hint = if inline {
                    Some(Hint {
                        key: string(&mut d)?,
                        offset: number(&mut d)?,
                        order: number(&mut d)?,
                        at: number(&mut d)? as usize,
                        len: number(&mut d)? as usize,
                    })
                } else {
                    None
                };
                if !visit(id as u32, hint)? {
                    let group = self.groups.partition_point(|(end, _)| u64::from(*end) <= id);
                    return Ok(self.groups.get(group).ok_or_else(bad)?.0);
                }
            }
            Ok(0)
        })
    }
    pub(super) fn resolve(&self, id: u32, h: &Hint) -> Result<SearchHit> {
        let group = self.groups.partition_point(|(end, _)| *end <= id);
        let first = if group == 0 {
            0
        } else {
            self.groups[group - 1].0 as usize
        };
        let span = self.read(self.width() * (self.buckets + 1 + first), self.width())?;
        let base = self.address(&mut Cursor::new(&span))?;
        let (hit, _) = self.parse_doc(&self.read(base.checked_add(h.at).ok_or_else(bad)?, h.len)?)?;
        if hit.key != h.key || hit.offset as u64 != h.offset || hit.order != h.order {
            return Err(bad());
        }
        Ok(hit)
    }
    pub(super) fn packed(&self) -> bool {
        self.packed
    }
    fn find(&self, key: &[u8]) -> Result<Vec<u8>> {
        io_class!(if key.first() == Some(&0) { 7 } else { 3 });
        let mut out = vec![];
        if self.packed && key.first() != Some(&0) {
            self.visit_term(key, |id| {
                write_u32(&mut out, id);
                Ok(true)
            })?;
        } else {
            self.chunks(key, None, |bytes| {
                out.extend_from_slice(bytes);
                Ok(0)
            })?;
        }
        Ok(out)
    }
    pub fn postings(&self, key: &[u8]) -> Result<Vec<u32>> {
        let b = self.find(key)?;
        if b.len() % 4 != 0 {
            return Err(bad());
        }
        Ok(b.chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
            .collect())
    }
    pub fn value(&self, key: &[u8]) -> Result<u64> {
        let b = self.find(&mask(0, key))?;
        if b.is_empty() {
            return Ok(0);
        }
        if b.len() % 8 != 0 {
            return Err(bad());
        }
        Ok(b.chunks_exact(8)
            .map(|v| u64::from_le_bytes(v.try_into().unwrap()))
            .max()
            .unwrap_or(0))
    }
    pub fn doc(&self, id: u32) -> Result<Doc> {
        io_class!(5);
        if id as u64 >= self.end - self.start {
            return Err(bad());
        }
        self.parse_doc(&self.entry(self.buckets + 1 + id as usize)?)
    }
    fn parse_doc(&self, bytes: &[u8]) -> Result<Doc> {
        let mut c = Cursor::new(bytes);
        let (offset, producer) = if self.packed {
            let off = number(&mut c)?;
            let stem = string(&mut c)?;
            let digest = sha256::hex(c.take(32).ok_or_else(bad)?);
            let order = number(&mut c)?;
            (off as i64, format!("{stem}/{digest}/{order}"))
        } else {
            (c.i64().ok_or_else(bad)?, c.str().ok_or_else(bad)?)
        };
        let (id, key, hash, order) = producer_parts(&producer).ok_or_else(bad)?;
        let path = if self.packed {
            string(&mut c)?
        } else {
            c.str().ok_or_else(bad)?
        };
        let state = match c.u8() {
            Some(0) => None,
            Some(1) => Some(c.str().ok_or_else(bad)?),
            _ => return Err(bad()),
        };
        if !(self.start..self.end).contains(&(offset as u64)) || c.pos != bytes.len() {
            return Err(bad());
        }
        Ok((
            SearchHit {
                offset,
                key: key.into(),
                revision_id: id.into(),
                order,
                path,
                sha256: hash.into(),
                score: None,
            },
            state,
        ))
    }
}

pub(super) fn seal(root: &Path, tables: &[Mem], chain: [u8; 32], cache: Cache, stats: &Stats) -> Result<Arc<Run>> {
    let mut docs = Vec::new();
    let mut postings: HashMap<&[u8], Vec<u32>> = HashMap::new();
    let mut latest: HashMap<&[u8], u64> = HashMap::new();
    for m in tables {
        let base = docs.len() as u32;
        docs.extend(m.docs.iter());
        for (k, ids) in &m.terms {
            postings.entry(k).or_default().extend(ids.iter().map(|i| i + base));
        }
        for (k, &value) in &m.masks {
            let old = latest.entry(k).or_default();
            *old = (*old).max(value);
        }
    }
    let start = docs[0].0.offset as u64;
    let end = start + docs.len() as u64;
    let mut perm: Vec<_> = (0..docs.len()).collect();
    perm.sort_unstable_by(|&a, &b| {
        let x = &docs[a].0;
        let y = &docs[b].0;
        (&x.key, &x.revision_id).cmp(&(&y.key, &y.revision_id))
    });
    let mut local = vec![0; perm.len()];
    for (i, &p) in perm.iter().enumerate() {
        local[p] = i as u32
    }
    let n = (postings.len() + latest.len()).div_ceil(4).max(1);
    // Hash order enables a sequential merge across different bucket counts.
    let mut entries = Vec::with_capacity(postings.len() + latest.len());
    for (key, ids) in &postings {
        entries.push((checksum(key), *key, Some(ids), 0u64))
    }
    let masks: Vec<_> = latest.iter().map(|(k, &v)| (mask(0, k), v)).collect();
    for (key, v) in &masks {
        entries.push((checksum(key), key.as_slice(), None, *v))
    }
    entries.sort_unstable_by_key(|e| e.0);
    let mut positions = Vec::with_capacity(perm.len() + 1);
    let mut catalogue = vec![];
    for &p in &perm {
        positions.push(catalogue.len());
        let (h, state) = &docs[p];
        var(&mut catalogue, h.offset as u64);
        pack(&mut catalogue, h.revision_id.rsplit_once('/').ok_or_else(bad)?.0);
        for pair in h.sha256.as_bytes().chunks_exact(2) {
            let nibble = |x: u8| if x <= b'9' { x - b'0' } else { x - b'a' + 10 };
            catalogue.push(nibble(pair[0]) * 16 + nibble(pair[1]))
        }
        var(&mut catalogue, h.order);
        pack(&mut catalogue, &h.path);
        catalogue.push(state.is_some() as u8);
        if let Some(sk) = state {
            write_str(&mut catalogue, sk)
        }
    }
    positions.push(catalogue.len());
    let mut data = vec![0; 8 * (n + 2 + perm.len())];
    let mut allowance = TARGET / 2;
    fn mark(data: &mut [u8], i: usize) {
        let len = data.len() as u64;
        data[i * 8..i * 8 + 8].copy_from_slice(&len.to_le_bytes())
    }
    let mut slot = 0;
    let mut payload = Vec::new();
    for (hash, key, ids, value) in entries {
        let at = ((hash as u64 * n as u64) >> 32) as usize;
        while slot <= at {
            mark(&mut data, slot);
            slot += 1;
        }
        var(&mut data, key.len() as u64);
        data.extend(key);
        if let Some(ids) = ids {
            payload.clear();
            let mut sorted: Vec<_> = ids.iter().map(|&i| local[i as usize]).collect();
            sorted.sort_unstable();
            // Local IDs already encode lexical order. Keep the prefix and
            // continuation adjacent, each with its own first delta, so old
            // readers, AND intersections and the merge translator still work.
            let (first, rest) = sorted.split_at(sorted.len().min(101));
            for (part, sorted) in [first, rest].into_iter().enumerate() {
                if sorted.is_empty() {
                    continue;
                }
                if part == 1 {
                    var(&mut data, key.len() as u64);
                    data.extend(key);
                    payload.clear();
                }
                let mut prev = 0;
                // Positions relative to the sorted leaf survive byte-for-byte catalogue merges.
                let cost = sorted
                    .iter()
                    .map(|&i| docs[perm[i as usize]].0.key.len() + 44)
                    .sum::<usize>();
                let inline = part == 0 && sorted.len() >= 8 && cost <= allowance;
                if inline {
                    allowance -= cost
                }
                for (j, &i) in sorted.iter().enumerate() {
                    let delta = (i - prev) as u64;
                    var(&mut payload, if j == 0 { delta * 2 + u64::from(inline) } else { delta });
                    if inline {
                        let pos = i as usize;
                        let h = &docs[perm[pos]].0;
                        pack(&mut payload, &h.key);
                        var(&mut payload, h.offset as u64);
                        var(&mut payload, h.order);
                        var(&mut payload, positions[pos] as u64);
                        var(&mut payload, (positions[pos + 1] - positions[pos]) as u64);
                    }
                    prev = i
                }
                var(&mut data, payload.len() as u64);
                data.extend_from_slice(&payload);
            }
        } else {
            var(&mut data, 8);
            write_u64(&mut data, value)
        }
    }
    while slot <= n {
        mark(&mut data, slot);
        slot += 1;
    }
    for (i, &off) in positions.iter().enumerate() {
        let ptr = (data.len() + off) as u64;
        data[8 * (n + 1 + i)..8 * (n + 2 + i)].copy_from_slice(&ptr.to_le_bytes());
    }
    data.extend(catalogue);

    let mut f = WIDE.to_vec();
    f.push(0);
    write_u64(&mut f, start);
    write_u64(&mut f, end);
    f.extend(chain);
    write_u64(&mut f, data.len() as u64);
    write_u32(&mut f, n as u32);
    write_str(&mut f, &docs[perm[0]].0.key);
    f.push((!latest.is_empty()) as u8);
    f.push(0);
    write_u32(&mut f, docs.len() as u32);
    write_str(&mut f, &docs[perm[0]].0.key);
    finish(&mut f);
    publish(root, &name(root, start), |out| {
        let mut frame = Vec::with_capacity(PAGE);
        for (i, page) in data.chunks(DATA).enumerate() {
            frame.clear();
            write_u64(&mut frame, start);
            write_u32(&mut frame, i as u32);
            frame.extend(page);
            frame.resize(PAGE - 4, 0);
            finish(&mut frame);
            out.write_all(&frame)?;
        }
        out.write_all(&f)
    })?;
    let run = Run::open(root, start, f, cache)?;
    drop(data);
    stats.bytes[0].fetch_add(run.file.byte_len().map_err(from_io)?, Relaxed);
    Ok(Arc::new(run))
}

pub(super) fn load(root: &Path) -> Result<View> {
    load_source(root, &Source::default())
}
pub(super) fn load_source(root: &Path, source: &Source<'_>) -> Result<View> {
    let bytes = source.bytes(root.join(MANIFEST_FILE), MAX_MANIFEST)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(bad());
    }
    let b = check(&bytes)?
        .strip_prefix(source.identity(root)?.as_slice())
        .ok_or_else(bad)?;
    let (mut c, recovery) = parse_recovery(b)?;
    let mut v = View {
        recovery,
        ..View::default()
    };
    let v3 = b.starts_with(b"DMANV003");
    while c.pos < b.len() {
        let n = c.u32().ok_or_else(bad)? as usize;
        let f = c.take(n).ok_or_else(bad)?;
        let r = Run::open_source(root, v.head.count, f.to_vec(), v.cache.clone(), source)?;
        v.head.count = r.end;
        v.head.chain = r.chain;
        v.runs.push(Arc::new(r))
    }
    if v.runs.is_empty() || ((v3 || b.starts_with(b"DMANV002")) && v.head.count != v.recovery.cut) {
        return Err(bad());
    }
    Ok(v)
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
pub(super) fn scrub_packed(v: &View) -> Result<()> {
    for r in &v.runs {
        for i in 0..r.len.div_ceil(DATA) {
            r.frame(i as u32)?;
        }
    }
    Ok(())
}

/// Reopen all structural metadata and bypass the query cache for every frame.
pub fn scrub(node: &Node, dir: &Path, ctx: &Context) -> Result<u64> {
    let v = open(node, dir)?.ok_or_else(bad)?;
    v.check(node)?;
    let mut count = 0;
    for r in &v.runs {
        for i in 0..r.len.div_ceil(DATA) {
            ctx.err()?;
            r.frame(i as u32)?;
            count += 1
        }
    }
    Ok(count)
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) wal: u64,
    cut: u64,
    dir_cut: u64,
    routes: Vec<u8>,
    live_cut: u64,
    live_crc: u32,
}
fn live_path(root: &Path, n: u64) -> PathBuf {
    root.join(format!("live-{n:016x}.bin"))
}
// With no live file the checksum slot tags the disk-backed projection.
const DISK_CURRENT: u32 = u32::from_le_bytes(*b"DISK");
impl Recovery {
    pub(super) fn restore(&self, node: &Node, root: &Path) -> Result<Option<current::Projection>> {
        if !self.routes.is_empty() {
            node.restore_routes(root, self.dir_cut, &self.routes)?
        }
        if self.live_cut == 0 {
            return match self.live_crc {
                0 => Ok(None),
                DISK_CURRENT => Ok(Some(current::Projection::on_disk())),
                _ => Err(bad()),
            };
        }
        current::Projection::load(&live_path(root, self.live_cut), self.live_cut, self.live_crc).map(Some)
    }
}
pub(super) fn publish_manifest(root: &Path, runs: &[Arc<Run>], stats: &Stats, r: &Recovery) -> Result<()> {
    let mut b = identity(root)?;
    b.extend(b"DMANV003");
    write_u64(&mut b, r.wal);
    write_u64(&mut b, runs.last().ok_or_else(bad)?.end);
    write_u64(&mut b, r.dir_cut);
    write_u32(&mut b, r.routes.len() as u32);
    b.extend(&r.routes);
    write_u64(&mut b, r.live_cut);
    write_u32(&mut b, r.live_crc);
    for run in runs {
        write_u32(&mut b, run.footer.len() as u32);
        b.extend(&run.footer);
    }
    finish(&mut b);
    if b.len() as u64 > MAX_MANIFEST {
        return Err(limit());
    }
    publish(root, &root.join(MANIFEST_FILE), |out| out.write_all(&b))?;
    stats.bytes[2].fetch_add(b.len() as u64, Relaxed);
    Ok(())
}
// Caller holds the publication mutex and has joined the seal worker. Until
// rename, every earlier manifest remains usable, including after a failed sync.
pub(super) fn checkpoint(w: &SegmentWriter) -> Result<()> {
    let runs = w.view.read().unwrap().runs.clone();
    let Some(last) = runs.last() else { return Ok(()) };
    let cut = last.end;
    let (dir_cut, routes, keep) = w.node.checkpoint_routes(&w.root, &Partition::new(TOPIC, 0))?;
    if dir_cut > cut {
        return Err(bad());
    }
    let mut current = w.current.lock().unwrap();
    let mut prior = w.stats.recovery.lock().unwrap();
    let (live_cut, live_crc) = if let Some(p) = current.as_mut() {
        p.refresh(w, &Context::background())?;
        if p.disk {
            (0, DISK_CURRENT)
        } else if p.head.count != cut {
            return Err(bad());
        } else if prior.live_cut == cut {
            (cut, prior.live_crc)
        } else {
            let data = p.encode()?;
            let crc = checksum(&data);
            publish(&w.root, &live_path(&w.root, cut), |out| out.write_all(&data))?;
            (cut, crc)
        }
    } else {
        (0, 0)
    };
    let wal = w.node.segmented_bytes()?;
    let next = Recovery {
        wal,
        cut,
        dir_cut,
        routes,
        live_cut,
        live_crc,
    };
    publish_manifest(&w.root, &runs, &w.stats, &next)?;
    *prior = next;
    w.stats.last_checkpoint.store(wal, Relaxed);
    *w.clock.lock().unwrap() = Instant::now();
    clean_checkpoint(&w.root, &keep, live_cut)
}
fn clean_checkpoint(root: &Path, keep: &[u64], live_cut: u64) -> Result<()> {
    // Clean only generated checkpoint names, after directory sync.
    for entry in goos::read_dir(root).map_err(|e| from_io(e.into()))? {
        let name = entry.name;
        let Some(name) = name.to_str() else { continue };
        for prefix in ["route-", "live-"] {
            if let Some(hex) = name
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(".bin"))
                .filter(|s| s.len() == 16)
            {
                if let Ok(id) = u64::from_str_radix(hex, 16) {
                    if (prefix == "route-" && !keep.contains(&id)) || (prefix == "live-" && live_cut != id) {
                        fs::remove_file(root.join(name)).map_err(from_io)?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "native-live"))]
pub(super) struct FrozenCheckpoint {
    runs: Vec<Arc<Run>>,
    recovery: Recovery,
    keep: Vec<u64>,
}
#[cfg(all(test, feature = "native-live"))]
impl FrozenCheckpoint {
    pub(super) fn capture(w: &SegmentWriter) -> Result<Self> {
        if w.current.lock().unwrap().is_some() {
            return Err(bad());
        }
        let view = w.view.read().unwrap();
        view.check(&w.node)?;
        let cut = view.head.count;
        let (dir_cut, routes, keep) = w.node.checkpoint_routes(&w.root, &Partition::new(TOPIC, 0))?;
        if dir_cut > cut {
            return Err(bad());
        }
        Ok(Self {
            runs: view.runs.clone(),
            keep,
            recovery: Recovery {
                wal: w.node.segmented_bytes()?,
                cut,
                dir_cut,
                routes,
                ..Default::default()
            },
        })
    }
    pub(super) fn install(mut self, root: &Path, stats: &Stats, run: Arc<Run>) -> Result<()> {
        if run.end != self.recovery.cut {
            return Err(bad());
        }
        self.runs.push(run);
        if root.join("test-checkpoint-failure").exists() {
            return Err(bad());
        }
        publish_manifest(root, &self.runs, stats, &self.recovery)?;
        let wal = self.recovery.wal;
        *stats.recovery.lock().unwrap() = self.recovery;
        stats.last_checkpoint.store(wal, Relaxed);
        clean_checkpoint(root, &self.keep, 0)
    }
}

#[test]
fn overlapping_seal_and_manifest_use_distinct_staging_files() {
    let root = super::super::tests::temp_store_dir("stage-isolation");
    goos::mkdir_all(&root).unwrap();
    let run = name(&root, 1);
    let manifest = root.join(MANIFEST_FILE);
    publish(&root, &run, |out| {
        out.write_all(b"run")?;
        publish(&root, &manifest, |m| m.write_all(b"manifest")).unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(run).unwrap(), b"run");
    assert_eq!(fs::read(manifest).unwrap(), b"manifest");
    goos::remove_all(&root).unwrap();
}

#[cfg(feature = "ordered-runs")]
pub(super) mod heads;

fn parse_recovery(b: &[u8]) -> Result<(Cursor<'_>, Recovery)> {
    let mut c = Cursor::new(b);
    let mut recovery = Recovery::default();
    let v3 = b.starts_with(b"DMANV003");
    if v3 || b.starts_with(b"DMANV002") {
        c.take(8);
        let wal = if v3 { c.u64().ok_or_else(bad)? } else { 0 };
        let cut = c.u64().ok_or_else(bad)?;
        let dir_cut = c.u64().ok_or_else(bad)?;
        let n = c.u32().ok_or_else(bad)? as usize;
        let routes = c.take(n).ok_or_else(bad)?.to_vec();
        let live_cut = c.u64().ok_or_else(bad)?;
        let live_crc = c.u32().ok_or_else(bad)?;
        if dir_cut > cut || live_cut > cut || (routes.is_empty() && dir_cut != 0) {
            return Err(bad());
        }
        recovery = Recovery {
            wal,
            cut,
            dir_cut,
            routes,
            live_cut,
            live_crc,
        };
    }

    Ok((c, recovery))
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
pub(super) fn restore_only_routes(node: &Node, root: &Path, journal_count: u64) -> Result<()> {
    let bytes = Source::default().bytes(root.join(MANIFEST_FILE), MAX_MANIFEST)?;
    let body = check(&bytes)?
        .strip_prefix(identity(root)?.as_slice())
        .ok_or_else(bad)?;
    let (_, r) = parse_recovery(body)?;
    if r.cut > journal_count {
        return Err(bad());
    }
    if !r.routes.is_empty() {
        node.restore_routes(root, r.dir_cut, &r.routes)?
    }
    Ok(())
}

#[cfg(test)]
mod wide_tests {
    use super::*;
    fn footer(len: u64, codec: u8) -> Vec<u8> {
        let mut b = WIDE.to_vec();
        b.push(codec);
        write_u64(&mut b, 0);
        write_u64(&mut b, 1);
        b.extend([0; 32]);
        write_u64(&mut b, len);
        write_u32(&mut b, 1);
        write_str(&mut b, "x");
        b.extend([0, 1]);
        write_u32(&mut b, 1);
        write_str(&mut b, "x");
        finish(&mut b);
        b
    }
    fn page(i: u32, bytes: &[u8]) -> Vec<u8> {
        let mut b = vec![0; 8];
        write_u32(&mut b, i);
        b.extend(bytes);
        b.resize(PAGE - 4, 0);
        finish(&mut b);
        b
    }
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn wide_logical_address_reads_above_four_gib() {
        let root = crate::index::tests::temp_store_dir("wide-logical");
        let f = File::create(path(&root, 0, 1, 1)).unwrap();
        let i = 1 + (u32::MAX as usize / DATA);
        let at = (i * DATA) as u64;
        let mut ptr = at.to_le_bytes().to_vec();
        write_u64(&mut ptr, at + 3);
        let footer = footer(at + 3, 0);
        f.write_all_at(&page(0, &ptr), 0).unwrap();
        f.write_all_at(&page(i as u32, b"abc"), (i * PAGE) as u64).unwrap();
        f.write_all_at(&footer, ((i + 1) * PAGE) as u64).unwrap();
        let run = Run::open(&root, 0, footer, Default::default()).unwrap();
        assert_eq!(run.entry(0).unwrap(), b"abc");
        dostoevsky_core::goos::remove_all(&root).unwrap()
    }
    #[test]
    #[cfg(feature = "index-codecs")]
    fn wide_physical_address_reads_above_four_gib() {
        let root = crate::index::tests::temp_store_dir("wide-physical");
        let name = path(&root, 0, 1, 1);
        let f = super::pages::PageFile::create(&name, &name).unwrap();
        let footer = footer(DATA as u64, 2);
        let mut writer = frames::Writer::new(&root, true, 1, 0).unwrap();
        writer.pos = (1u64 << 32) + 41;
        writer.append(&f, 0, &page(0, b"abc")).unwrap();
        let at = writer.finish(&f, 1).unwrap();
        f.write_all_at(&footer, at).unwrap();
        let run = Run::open(&root, 0, footer, Default::default()).unwrap();
        assert_eq!(run.read(0, 3).unwrap(), b"abc");
        dostoevsky_core::goos::remove_all(&root).unwrap()
    }
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
thread_local! {pub(super) static LIVE_SYNC:std::cell::Cell<Option<u64>>=const{std::cell::Cell::new(None)};}
