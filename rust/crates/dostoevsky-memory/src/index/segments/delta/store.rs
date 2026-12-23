//! Immutable exact rows. The root protects the fences and each leaf checksum.
//! A filter exists only for a freshly built run and is never read from disk.
use super::*;
pub(super) mod levels;
use dostoevsky_format::crc32c::checksum;
use std::hash::{DefaultHasher, Hash, Hasher};
const PAGE: usize = 4096;
const SETS: usize = 256;
const FILTER_CAP: usize = 16 << 20;
const FAN: usize = 8;
use std::sync::atomic::{AtomicBool, Ordering};
type Rows = BTreeMap<Vec<u8>, Vec<u8>>;

struct Slot {
    file: std::sync::Weak<Input>,
    index: usize,
    data: Arc<Vec<u8>>,
    used: bool,
}
#[derive(Default)]
pub(super) struct Set {
    hand: usize,
    slots: [Option<Slot>; 4],
}
pub(super) struct Cache(pub(super) Vec<Set>);
impl Default for Cache {
    fn default() -> Self {
        Self((0..SETS).map(|_| Set::default()).collect())
    }
}
impl Set {
    pub(super) fn get(&mut self, file: &Arc<Input>, index: usize) -> Option<Arc<Vec<u8>>> {
        let s = self
            .slots
            .iter_mut()
            .flatten()
            .find(|s| s.index == index && std::ptr::eq(s.file.as_ptr(), Arc::as_ptr(file)))?;
        s.used = true;
        Some(s.data.clone())
    }
    pub(super) fn put(&mut self, file: &Arc<Input>, index: usize, data: Arc<Vec<u8>>) {
        loop {
            let i = self.hand;
            self.hand = (i + 1) % 4;
            if let Some(s) = &mut self.slots[i] {
                if s.used {
                    s.used = false;
                    continue;
                }
            }
            self.slots[i] = Some(Slot {
                file: Arc::downgrade(file),
                index,
                data,
                used: true,
            });
            break;
        }
    }
}
#[derive(Clone)]
#[repr(align(64))]
struct Line([u8; 64]);
#[derive(Default)]
struct Filter {
    lines: Vec<Line>,
    classic: bool,
}
impl Filter {
    fn new(bytes: usize) -> Self {
        Self {
            lines: vec![Line([0; 64]); bytes.div_ceil(64)],
            classic: cfg!(test) && std::env::var_os("LIVE_CLASSIC").is_some(),
        }
    }
    fn len(&self) -> usize {
        self.lines.len() * 64
    }
    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
    fn positions(&self, key: &[u8]) -> impl Iterator<Item = usize> + use<> {
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        self.hash_positions(h.finish())
    }
    fn hash_positions(&self, x: u64) -> impl Iterator<Item = usize> + use<> {
        let len = self.lines.len().max(1);
        let base = if self.classic {
            0
        } else {
            ((x as u128 * len as u128) >> 64) as usize * 512
        };
        let bits = if self.classic { len * 512 } else { 512 };
        // Use disjoint hash bits for the line, the first bit and stride.
        let stride = if self.classic {
            x.rotate_left(32) | 1
        } else {
            (x >> 9) | 1
        };
        (0u64..7).map(move |i| base + x.wrapping_add(i.wrapping_mul(stride)) as usize % bits)
    }
    fn add(&mut self, k: &[u8]) {
        if self.is_empty() {
            return;
        }
        let mut h = DefaultHasher::new();
        k.hash(&mut h);
        self.add_hash(h.finish());
    }
    fn add_hash(&mut self, x: u64) {
        if self.is_empty() {
            return;
        }
        for p in self.hash_positions(x) {
            self.lines[p / 512].0[(p / 8) % 64] |= 1 << (p % 8)
        }
    }
    fn rejects(&self, k: &[u8]) -> bool {
        !self.is_empty()
            && self
                .positions(k)
                .any(|p| self.lines[p / 512].0[(p / 8) % 64] & (1 << (p % 8)) == 0)
    }
}
use super::directory::Directory;
pub(in super::super) struct Run {
    #[cfg(test)]
    fixed: Option<KeyFilter>,
    certificate: Option<counter::Certificate>,
    id: u64,
    pub(super) level: u8,
    indexed: bool,
    framed: bool,
    rows: u64,
    meta_len: u64,
    meta_crc: u32,
    pub(super) path: PathBuf,
    retired: AtomicBool,
    file: Arc<Input>,
    fences: Directory,
    filter: Mutex<Filter>,
}
#[cfg(test)]
static KEY_RESIDENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
struct KeyFilter(Filter);
#[cfg(test)]
impl KeyFilter {
    fn reserve(bytes: usize) -> Self {
        let rounded = bytes.div_ceil(64) * 64;
        let ok = KEY_RESIDENT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(rounded).filter(|v| *v <= FILTER_CAP)
            })
            .is_ok();
        Self(Filter::new(if ok { rounded } else { 0 }))
    }
}
#[cfg(test)]
impl Drop for KeyFilter {
    fn drop(&mut self) {
        KEY_RESIDENT.fetch_sub(self.0.len(), Ordering::Relaxed);
    }
}
#[cfg(test)]
pub(super) fn key_stats(cut: &LiveCut) -> (usize, usize) {
    (
        KEY_RESIDENT.load(Ordering::Relaxed),
        cut.runs.iter().map(|r| r.filter.lock().unwrap().len()).sum(),
    )
}
fn path(root: &Path, id: u64) -> PathBuf {
    root.join(format!("view-{id:016x}.kv"))
}
fn blob(c: &mut Cursor<'_>) -> Option<Vec<u8>> {
    let n = c.u32()?;
    Some(c.take(n as usize)?.to_vec())
}
fn emit(b: &mut Vec<u8>, v: &[u8]) {
    write_u32(b, v.len() as u32);
    b.extend_from_slice(v)
}
// New data pages end with little-endian offsets followed by the count.
// CRC covers both. A legacy page has no such suffix.
#[derive(Clone, Copy, Default)]
struct Restarts {
    slots: [u16; 32],
    n: usize,
}
fn field<'a>(c: &mut Cursor<'a>) -> Result<&'a [u8]> {
    let len = c.u32().ok_or_else(bad)? as usize;
    c.take(len).ok_or_else(bad)
}
impl Restarts {
    fn parse(bytes: &[u8]) -> Result<(Self, usize)> {
        let len = bytes.len().checked_sub(2).ok_or_else(bad)?;
        let mut n = u16::from_le_bytes(bytes[len..].try_into().unwrap()) as usize;
        let mut len = len;
        if n == 65535 && bytes.len() == 4068 {
            len = u16::from_le_bytes(bytes[4064..4066].try_into().unwrap()) as usize;
            if !(2..=4064).contains(&len) || bytes[len..4064].iter().any(|&x| x != 0) {
                return Err(bad());
            }
            len -= 2;
            n = u16::from_le_bytes(bytes[len..len + 2].try_into().unwrap()) as usize;
        }
        if !(1..=32).contains(&n) {
            return Err(bad());
        }
        let end = len.checked_sub(n * 2).ok_or_else(bad)?;
        let mut slots = [0; 32];
        for (i, p) in bytes[end..len].chunks_exact(2).enumerate() {
            let off = u16::from_le_bytes([p[0], p[1]]);
            if (i == 0 && off != 0) || (i > 0 && off <= slots[i - 1]) || off as usize + 8 > end {
                return Err(bad());
            }
            slots[i] = off;
        }
        Ok((Self { slots, n }, end))
    }
    fn write(&self, b: &mut Vec<u8>) {
        for v in &self.slots[..self.n] {
            b.extend(v.to_le_bytes())
        }
        b.extend((self.n as u16).to_le_bytes());
    }
    fn start(&self, bytes: &[u8], key: &[u8], r: &mut usize) -> Result<usize> {
        if self.n <= 1 {
            return Ok(0);
        }
        let le = |i: usize| -> Result<bool> {
            #[cfg(test)]
            LEAVES.with(|s| s.borrow_mut()[6] += 1);
            Ok(field(&mut Cursor::new(bytes.get(self.slots[i] as usize..).ok_or_else(bad)?))? <= key)
        };
        let mut lo = *r;
        let mut step = 1;
        while lo + step < self.n && le(lo + step)? {
            lo += step;
            step *= 2
        }
        let mut hi = (lo + step).min(self.n);
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if le(mid)? {
                lo = mid
            } else {
                hi = mid
            }
        }
        *r = lo;
        Ok(self.slots[lo] as usize)
    }
}
fn exact<'a>(bytes: &'a [u8], start: usize, key: &[u8]) -> Result<Option<&'a [u8]>> {
    let mut c = Cursor::new(&bytes[start..]);
    while !c.finished() {
        let k = field(&mut c)?;
        let v = field(&mut c)?;
        if k >= key {
            return Ok((k == key).then_some(v));
        }
    }
    Ok(None)
}
// CRC covers the encoded header and body. A raw fallback always carries
// a zero tag, so a frame never depends on guessing compression from bytes.
fn encode_frame(bytes: &[u8]) -> Vec<u8> {
    let mut data = lz4_flex::block::compress_prepend_size(bytes);
    if data.len() >= bytes.len() {
        data.clear();
        data.push(0);
        data.extend(bytes)
    } else {
        data.insert(0, 1)
    }
    data
}
fn decode_frame(frame: &[u8]) -> Result<Vec<u8>> {
    match frame.split_first() {
        Some((0, data)) if !data.is_empty() && data.len() <= MAX_ROW + 4 => Ok(data.to_vec()),
        Some((1, data)) if data.len() >= 4 => {
            let n = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
            if n > MAX_ROW + 4 || n <= data.len() {
                return Err(bad());
            }
            let v = lz4_flex::block::decompress(&data[4..], n).map_err(|_| bad())?;
            if v.len() != n {
                return Err(bad());
            }
            Ok(v)
        }
        _ => Err(bad()),
    }
}
impl Run {
    pub(super) fn lookup(&self, key: &[u8], cut: &LiveCut, gen: usize) -> Result<Option<Vec<u8>>> {
        {
            let filter = self.filter.lock().unwrap();
            if filter.rejects(key) {
                return Ok(None);
            }
        }
        let index = self.fences.locate(&self.file, key)?;
        let Some((_, at, len, crc)) = self.fences.get(&self.file, index)? else {
            return Ok(None);
        };
        let set = (index ^ gen.wrapping_mul(73)) % SETS;
        let hit = cut.cache.lock().unwrap().0[set].get(&self.file, index);
        let bytes = if let Some(hit) = hit {
            hit
        } else {
            let mut v = vec![0; len];
            self.file.read_exact_at(&mut v, at).map_err(from_io)?;
            #[cfg(test)]
            loaded(key);
            if checksum(&v) != crc {
                return Err(bad());
            }
            if self.framed {
                v = decode_frame(&v)?
            }
            let v = Arc::new(v);
            if v.len() <= PAGE {
                cut.cache.lock().unwrap().0[set].put(&self.file, index, v.clone())
            }
            v
        };
        let (idx, end) = if self.indexed {
            Restarts::parse(&bytes)?
        } else {
            (Restarts::default(), len)
        };
        let start = idx.start(&bytes[..end], key, &mut 0)?;
        Ok(exact(&bytes[..end], start, key)?.map(<[u8]>::to_vec))
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if self.retired.load(Ordering::Acquire) {
            let _ = crate::index::segments::retire_export_file(&self.path);
            if self.path.extension().is_some_and(|s| s == "kv") {
                let _ = fs::remove_file(self.path.with_extension("native-guide"));
            }
        }
    }
}
#[cfg(test)]
thread_local! {pub(super) static LEAVES:std::cell::RefCell<[u64;7]>=const{std::cell::RefCell::new([0;7])};}
type Pair = (Vec<u8>, Vec<u8>);
// Sequential scan outside Clock. A cursor owns at most one verified leaf.
pub(super) struct Scan<'a> {
    run: &'a Run,
    idx: usize,
    start: Option<Vec<u8>>,
    next_key: Option<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    restarts: Restarts,
    group: usize,
}
impl Run {
    pub(super) fn scan(&self, start: &[u8]) -> Scan<'_> {
        Scan {
            run: self,
            idx: 0,
            start: Some(start.to_vec()),
            next_key: None,
            buf: Vec::new(),
            pos: 0,
            restarts: Restarts::default(),
            group: 0,
        }
    }
}
// Keys must be strictly increasing. Preserve lookahead across adjacent probes.
pub(super) struct Ordered<'a> {
    scan: Scan<'a>,
}
impl Run {
    pub(super) fn ordered(&self) -> Ordered<'_> {
        Ordered { scan: self.scan(&[]) }
    }
}
impl Ordered<'_> {
    pub(super) fn find(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        {
            #[cfg(test)]
            let t = Instant::now();
            #[cfg(test)]
            let guard = if self.scan.run.fixed.is_some() {
                None
            } else {
                Some(self.scan.run.filter.lock().unwrap())
            };
            #[cfg(test)]
            let filter = self
                .scan
                .run
                .fixed
                .as_ref()
                .map(|v| &v.0)
                .or(guard.as_deref())
                .ok_or_else(bad)?;
            #[cfg(not(test))]
            let filter = self.scan.run.filter.lock().unwrap();
            #[cfg(test)]
            if key.first() == Some(&b't') {
                super::pipeline::dictionary_probe(filter.is_empty());
            }
            let reject = filter.rejects(key);
            #[cfg(test)]
            pipeline::measure(|d| {
                d.bloom_probes += 1;
                d.bloom_probe_ns += t.elapsed().as_nanos() as u64;
                d.rejects += u64::from(reject);
            });
            if reject {
                return Ok(None);
            }
            #[cfg(test)]
            {
                let bypass = filter.is_empty();
                drop(guard);
                self.scan.profile_seek(key, Some(bypass))
            }
            #[cfg(not(test))]
            {
                drop(filter);
                self.scan.seek(key)
            }
        }
    }
}
impl Scan<'_> {
    #[cfg(test)]
    fn profile_seek(&mut self, key: &[u8], bypass: Option<bool>) -> Result<Option<Vec<u8>>> {
        let before = LEAVES.with(|s| s.borrow()[0]);
        let v = self.seek(key)?;
        let load = LEAVES.with(|s| s.borrow()[0]) - before;
        pipeline::measure(|d| {
            if bypass == Some(true) {
                d.bypass_loads += load
            }
            if v.is_some() {
                d.hits_loaded += load;
                d.hits_reused += 1 - load
            } else {
                match bypass {
                    Some(false) => d.fp_leaf_loads += load,
                    Some(true) => d.bypass_misses += load,
                    None => d.membership_misses += load,
                }
            }
        });
        Ok(v)
    }
    fn jump(&self, key: &[u8]) -> Result<bool> {
        if self.start.is_some() {
            return Ok(true);
        }
        Ok(self.next_key.as_deref().is_some_and(|k| k <= key))
    }

    fn seek(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.jump(key)? {
            self.start = None;
            #[cfg(test)]
            let t = Instant::now();
            self.idx = self.run.fences.locate(&self.run.file, key)?;
            #[cfg(test)]
            pipeline::measure(|d| d.directory_ns += t.elapsed().as_nanos() as u64);
            if !self.load()? {
                return Ok(None);
            }
            #[cfg(test)]
            loaded(key);
        }
        #[cfg(test)]
        let t = Instant::now();
        let v = self.decode_seek(key);
        #[cfg(test)]
        pipeline::measure(|d| d.row_decode_and_copy_ns += t.elapsed().as_nanos() as u64);
        v
    }
    fn decode_seek(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.pos < self.buf.len() {
            self.pos = self.pos.max(self.restarts.start(&self.buf, key, &mut self.group)?);
        }
        while self.pos < self.buf.len() {
            #[cfg(test)]
            LEAVES.with(|s| s.borrow_mut()[5] += 1);
            let mut c = Cursor::new(&self.buf[self.pos..]);
            let k = field(&mut c)?;
            let v = field(&mut c)?;
            if k > key {
                return Ok(None);
            }
            self.pos += c.pos;
            if k == key {
                #[cfg(test)]
                LEAVES.with(|s| s.borrow_mut()[4] += 1);
                return Ok(Some(v.to_vec()));
            }
        }
        Ok(None)
    }
    fn load(&mut self) -> Result<bool> {
        #[cfg(test)]
        let tick = Instant::now();
        let desc = self.run.fences.get(&self.run.file, self.idx)?;
        #[cfg(test)]
        pipeline::measure(|d| d.directory_ns += tick.elapsed().as_nanos() as u64);
        let Some((_, at, len, crc)) = desc else {
            self.buf.clear();
            self.pos = 0;
            self.next_key = None;
            return Ok(false);
        };
        #[cfg(test)]
        let t = Instant::now();
        self.buf.resize(len, 0);
        self.run.file.read_exact_at(&mut self.buf, at).map_err(from_io)?;
        #[cfg(test)]
        let read = t.elapsed();
        if checksum(&self.buf) != crc {
            return Err(bad());
        }
        #[cfg(test)]
        LEAVES.with(|s| {
            let mut n = s.borrow_mut();
            n[0] += 1;
            n[1] += len as u64;
            n[2] += read.as_nanos() as u64;
            n[3] += (t.elapsed() - read).as_nanos() as u64;
        });
        if self.run.framed {
            self.buf = decode_frame(&self.buf)?
        }
        if self.run.indexed {
            let (idx, end) = Restarts::parse(&self.buf)?;
            self.buf.truncate(end);
            self.restarts = idx;
            self.group = 0;
        }
        self.idx += 1;
        self.next_key = self.run.fences.get(&self.run.file, self.idx)?.map(|f| f.0);
        self.pos = 0;
        Ok(true)
    }
    pub(super) fn read(&mut self) -> Result<Option<Pair>> {
        if self.pos == self.buf.len() {
            if let Some(start) = self.start.take() {
                self.idx = self.run.fences.locate(&self.run.file, &start)?
            }
            if !self.load()? {
                return Ok(None);
            }
        }
        let mut c = Cursor::new(&self.buf[self.pos..]);
        #[cfg(test)]
        LEAVES.with(|s| s.borrow_mut()[4] += 1);
        let key = blob(&mut c).ok_or_else(bad)?;
        let value = blob(&mut c).ok_or_else(bad)?;
        self.pos += c.pos;
        Ok(Some((key, value)))
    }
}
// Strictly increasing offsets let one verified leaf satisfy many probes.
// If the next offset skips a range, jump directly to its fence.
pub(super) struct Membership<'a> {
    frame: forward::Frame,
    forward: Option<&'a forward::Forward>,
    cut: &'a LiveCut,
    sources: Vec<Scan<'a>>,
    prev: Option<u64>,
}
impl<'a> Membership<'a> {
    pub(super) fn new(cut: &'a LiveCut) -> Self {
        Self {
            frame: forward::Frame::default(),
            forward: cut.forward.as_deref(),
            cut,
            sources: cut.runs.iter().rev().map(|r| r.scan(b"d")).collect(),
            prev: None,
        }
    }
    pub(super) fn get(&mut self, off: u64) -> Result<Option<Vec<u8>>> {
        self.hinted(off, None)
    }
    pub(super) fn hinted(&mut self, off: u64, hint: Option<forward::Hint>) -> Result<Option<Vec<u8>>> {
        if self.prev.is_some_and(|v| off <= v) {
            return Err(bad());
        }
        self.prev = Some(off);
        let key = doc_key(off);
        if let Some(v) = self.cut.latest(&key) {
            return Ok((!v.is_empty()).then_some(v));
        }
        if let Some(f) = self.forward {
            if let Some(h) = hint {
                return f.direct(off, h, &mut self.frame);
            }
            return f.read(off, &mut self.frame);
        }
        for scan in &mut self.sources {
            #[cfg(test)]
            let value = scan.profile_seek(&key, None)?;
            #[cfg(not(test))]
            let value = scan.seek(&key)?;
            if let Some(v) = value {
                return Ok((!v.is_empty()).then_some(v));
            }
        }
        Ok(None)
    }
}
// Each key-state row is a complete replacement. Unioning equal-order rows
// would resurrect a tie removed by a later snapshot.
// Stable loser tree. Smaller input ordinal wins equal keys so operands
// compose in chronological order. Empty inputs and padding always lose.
struct Tournament {
    loser: Vec<usize>,
    winner: usize,
}
impl Tournament {
    fn beats(heads: &[Option<Pair>], i: usize, j: usize) -> bool {
        match (
            heads.get(i).and_then(Option::as_ref),
            heads.get(j).and_then(Option::as_ref),
        ) {
            (Some((a, _)), Some((b, _))) => a < b || (a == b && i < j),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => i < j,
        }
    }
    fn new(heads: &[Option<Pair>]) -> Self {
        let n = heads.len().next_power_of_two();
        let mut loser = vec![0; n];
        let mut w = vec![0; n * 2];
        for i in 0..n {
            w[n + i] = i
        }
        for i in (1..n).rev() {
            let (a, b) = (w[i * 2], w[i * 2 + 1]);
            (w[i], loser[i]) = if Self::beats(heads, a, b) { (a, b) } else { (b, a) };
        }
        Self { loser, winner: w[1] }
    }
    fn replay(&mut self, heads: &[Option<Pair>]) {
        let mut i = (self.loser.len() + self.winner) / 2;
        while i > 0 {
            if Self::beats(heads, self.loser[i], self.winner) {
                std::mem::swap(&mut self.winner, &mut self.loser[i])
            }
            i /= 2
        }
    }
}
struct Merge<'a> {
    scans: Vec<Scan<'a>>,
    heads: Vec<Option<Pair>>,
    tree: Tournament,
    floor: Option<(Vec<u8>, u64)>,
}
impl<'a> Merge<'a> {
    fn new(runs: &'a [Arc<Run>]) -> Result<Self> {
        Self::starting(runs, &[])
    }
    fn starting(runs: &'a [Arc<Run>], start: &[u8]) -> Result<Self> {
        let mut scans: Vec<_> = runs.iter().map(|r| r.scan(start)).collect();
        let heads = scans
            .iter_mut()
            .map(|s| {
                let mut h = s.read()?;
                while h.as_ref().is_some_and(|(k, _)| k.as_slice() < start) {
                    h = s.read()?;
                }
                Ok(h)
            })
            .collect::<Result<Vec<_>>>()?;
        let tree = Tournament::new(&heads);
        Ok(Self {
            scans,
            heads,
            tree,
            floor: None,
        })
    }
    fn read(&mut self) -> Result<Option<Pair>> {
        loop {
            let Some((k, mut v)) = self.heads.get_mut(self.tree.winner).and_then(Option::take) else {
                return Ok(None);
            };
            loop {
                let i = self.tree.winner;
                self.heads[i] = self.scans[i].read()?;
                self.tree.replay(&self.heads);
                let Some(head) = self.heads.get_mut(self.tree.winner) else {
                    break;
                };
                if !head.as_ref().is_some_and(|(other, _)| *other == k) {
                    break;
                }
                let (_, new) = head.take().ok_or_else(bad)?;
                v = if k.first() == Some(&b'c') {
                    counter::combine(&v, &new)?
                } else {
                    new
                };
            }
            if matches!(k.first(), Some(b'p' | b'q')) {
                let n = if k[0] == b'p' {
                    5
                } else {
                    2 + *k.get(1).ok_or_else(bad)? as usize
                };
                if k.len() == n {
                    self.floor = Some((k.clone(), number(&v)?))
                } else if k.len() != n + 16 {
                    return Err(bad());
                } else if self
                    .floor
                    .as_ref()
                    .is_some_and(|(t, f)| t == &k[..n] && u64::from_be_bytes(k[n..n + 8].try_into().unwrap()) < *f)
                {
                    continue;
                }
            }
            return Ok(Some((k, v)));
        }
    }
}
fn manifest(root: &Path, id: u64) -> PathBuf {
    root.join(format!("view-root-{id:016x}.meta"))
}
impl LiveCut {
    pub(super) fn load(root: &Path) -> Result<Self> {
        Self::load_source(root, &Source::default())
    }
    pub(in super::super) fn load_source(root: &Path, source: &Source<'_>) -> Result<Self> {
        let p = root.join("DELTA");
        if source.resolve.is_none() && !p.try_exists().map_err(from_io)? {
            return Ok(Self::default());
        }
        let file = source.open(&p)?;
        let mut header = [0; 64];
        file.read_exact_at(&mut header, 0).map_err(from_io)?;
        // The old experimental sidecar is rebuildable from the authoritative journal.
        if &header[..8] == b"DLIVE001" {
            return Ok(Self::default());
        }
        if file.byte_len().map_err(from_io)? != 64 {
            return Err(bad());
        }
        let mut h = Cursor::new(disk::check(&header)?);
        let clustered = &header[..8] == b"DLIVE008";
        let vertical = &header[..8] == b"DLIVE014";
        let semantic_layout = &header[..8] == b"DLIVE016";
        if source.resolve.is_some() && !semantic_layout {
            return Err(bad());
        }
        let accounted = semantic_layout || &header[..8] == b"DLIVE015";
        let managed = accounted || vertical || &header[..8] == b"DLIVE013";
        let hinted = managed || &header[..8] == b"DLIVE012";
        let leveled = hinted || &header[..8] == b"DLIVE011";
        let split = leveled || &header[..8] == b"DLIVE010";
        let compressed = split || &header[..8] == b"DLIVE009";
        let blind = compressed || clustered || &header[..8] == b"DLIVE007";
        let exact = blind || &header[..8] == b"DLIVE006";
        let modern = exact || matches!(&header[..8], b"DLIVE004" | b"DLIVE005");
        let operands = matches!(&header[..8], b"DLIVE003" | b"DLIVE005");
        if h.take(8) != Some(b"DLIVE002") && !operands && !modern {
            return Err(bad());
        }
        let serial = h.u64().ok_or_else(bad)?;
        let hash = h.take(32).ok_or_else(bad)?;
        let m = manifest(root, serial);
        let mut chain = None;
        let mut image = None;
        let b = if semantic_layout {
            let started = Instant::now();
            let ver = semantic::Chain::open_source(root, number(&header[48..56])?, serial, source)?;
            let (m, f) = ver.images()?;
            if std::env::var_os("DOST_PROFILE").is_some() {
                eprintln!("semantic_open_ms={:.3}", started.elapsed().as_secs_f64() * 1000.);
            }
            chain = Some(Arc::new(Mutex::new(ver)));
            image = Some(f);
            m
        } else if accounted {
            versions::load(root, manifest, serial)?
        } else {
            if fs::metadata(&m).map_err(from_io)?.len() > 65536 {
                return Err(bad());
            }
            pages::read_disk(m).map_err(from_io)?
        };
        if sha256::digest(&b) != hash {
            return Err(bad());
        }
        let mut c = Cursor::new(&b);
        let identity = source.identity(root)?;
        if c.take(identity.len()) != Some(&identity) {
            return Err(bad());
        }
        let mut cut = Self {
            semantic: chain,
            exact,
            blind,
            clustered,
            operands,
            serial,
            ..Self::default()
        };
        cut.head.count = c.u64().ok_or_else(bad)?;
        cut.head.chain.copy_from_slice(c.take(32).ok_or_else(bad)?);
        cut.last_id = c.u32().ok_or_else(bad)?;
        let stage = Instant::now();
        if split {
            cut.forward = Some(Arc::new(forward::Forward::load_layout(
                root,
                serial,
                c.u32().ok_or_else(bad)?,
                managed,
                vertical,
                accounted,
                image,
                source,
            )?));
        }
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("forward_ms={:.3}", stage.elapsed().as_secs_f64() * 1000.);
        }
        if hinted {
            Arc::make_mut(cut.forward.as_mut().ok_or_else(bad)?).hinted = true;
        }
        let stage = Instant::now();
        if leveled {
            cut.levels = Some(Arc::new(levels::Levels::load_source(root, &mut c, &cut.cache, source)?));
        }
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("levels_ms={:.3}", stage.elapsed().as_secs_f64() * 1000.);
        }
        let mut ids = BTreeSet::new();
        while !c.finished() {
            let id = c.u64().ok_or_else(bad)?;
            if id == 0 || id > serial || !ids.insert(id) {
                return Err(bad());
            }

            let flags = c.u8().ok_or_else(bad)?;
            let indexed = modern && flags & 128 != 0;
            let framed = compressed && flags & 64 != 0;
            let level = flags & if compressed { 63 } else { 127 };
            if framed && (!indexed || level == 0) {
                return Err(bad());
            }
            if !modern && level != flags {
                return Err(bad());
            }
            let rows = c.u64().ok_or_else(bad)?;
            let meta_len = c.u64().ok_or_else(bad)?;
            let meta_crc = c.u32().ok_or_else(bad)?;
            let p = path(root, id);
            let file = Arc::new(source.table(&p, &[])?);
            let start = file
                .byte_len()
                .map_err(from_io)?
                .checked_sub(meta_len)
                .ok_or_else(bad)?;
            io_class!(1);
            let started = Instant::now();
            let fences = Directory::open(root, source, &p, &file, (start, meta_len, meta_crc), cut.cache.clone())?;
            if std::env::var_os("DOST_PROFILE").is_some() {
                eprintln!(
                    "kv_footer_open_ms={:.3} bytes={meta_len}",
                    started.elapsed().as_secs_f64() * 1000.
                );
            }
            cut.runs.push(Arc::new(Run {
                certificate: None,
                id,
                level,
                indexed,
                framed,
                rows,
                path: p,
                retired: AtomicBool::new(false),
                file,
                fences,
                #[cfg(test)]
                fixed: None,
                filter: Mutex::default(),
                meta_len,
                meta_crc,
            }))
        }
        if !ids.contains(&serial) {
            return Err(bad());
        }
        // Pinned read-only snapshots have no background maintenance.
        if source.defer {
            return Ok(cut);
        }
        let stage = Instant::now();
        cut.debt = debt::Debt::recover(&cut)?;
        if cut.blind {
            cut.candidates = Arc::new(Mutex::new(exact::Tracker::restore(&cut)?));
        }
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("debt_recover_ms={:.3}", stage.elapsed().as_secs_f64() * 1000.);
        }
        Ok(cut)
    }
    pub(super) fn save(&self, root: &Path, old: &LiveCut) -> Result<()> {
        #[cfg(test)]
        let save_started = Instant::now();
        if !self.mem.is_empty() {
            return Err(bad());
        }
        let mut m = disk::identity(root)?;
        write_u64(&mut m, self.head.count);
        m.extend(self.head.chain);
        write_u32(&mut m, self.last_id);
        let accounted = self.forward.as_ref().is_some_and(|f| f.accounted);
        let prev = if old.forward.as_ref().is_some_and(|f| f.accounted) {
            old.serial
        } else {
            0
        };
        let mut fm = vec![];
        let mut retire_maps = vec![];
        if let Some(f) = &self.forward {
            let (crc, expired) = f.save_with(
                root,
                self.serial,
                old.forward.as_deref(),
                prev,
                self.semantic.as_ref().map(|_| &mut fm),
            )?;
            retire_maps = expired;
            write_u32(&mut m, crc)
        }
        if let Some(l) = &self.levels {
            if self.forward.is_none() {
                return Err(bad());
            }
            l.encode(&mut m)
        }
        let compressed = self.forward.is_some() || self.runs.iter().any(|r| r.framed);
        if compressed && (!self.blind || self.clustered) {
            return Err(bad());
        }
        for r in &self.runs {
            write_u64(&mut m, r.id);
            if r.level >= if compressed { 64 } else { 128 } {
                return Err(limit());
            }
            m.push(r.level | if r.framed { 64 } else { 0 } | if r.indexed { 128 } else { 0 });
            write_u64(&mut m, r.rows);
            write_u64(&mut m, r.meta_len);
            write_u32(&mut m, r.meta_crc);
        }
        let mut retire_manifests = vec![];
        let mut retire_log = vec![];
        let mut base = 0;
        if let Some(chain) = &self.semantic {
            (base, retire_log) = chain
                .lock()
                .map_err(|_| bad())?
                .prepare(root, self.serial, old.serial, &m, &fm)?;
        } else if accounted {
            retire_manifests = versions::publish(root, manifest, self.serial, prev, &m)?;
        } else {
            if m.len() > 65536 {
                return Err(limit());
            }
            disk::publish(root, &manifest(root, self.serial), |w| w.write_all(&m))?;
        }
        let mut b = if self.semantic.is_some() {
            b"DLIVE016"
        } else if self.forward.as_ref().is_some_and(|f| f.accounted) {
            b"DLIVE015"
        } else if self.forward.as_ref().is_some_and(|f| f.vertical) {
            b"DLIVE014"
        } else if self.forward.as_ref().is_some_and(|f| f.managed) {
            b"DLIVE013"
        } else if self.forward.as_ref().is_some_and(|f| f.hinted) {
            b"DLIVE012"
        } else if self.levels.is_some() {
            b"DLIVE011"
        } else if self.forward.is_some() {
            b"DLIVE010"
        } else if compressed {
            b"DLIVE009"
        } else if self.clustered {
            b"DLIVE008"
        } else if self.blind {
            b"DLIVE007"
        } else if self.exact {
            b"DLIVE006"
        } else if self.operands {
            b"DLIVE005"
        } else {
            b"DLIVE004"
        }
        .to_vec();
        write_u64(&mut b, self.serial);
        b.extend(sha256::digest(&m));
        write_u64(&mut b, base);
        b.resize(60, 0);
        disk::finish(&mut b);
        #[cfg(test)]
        crash_point("before");
        disk::publish(root, &root.join("DELTA"), |w| w.write_all(&b))?;
        #[cfg(test)]
        crash_point("after");
        #[cfg(test)]
        if root.join("test-sync-failure").exists() {
            return Err(bad());
        }
        if let (Some(a), Some(b)) = (&self.levels, &old.levels) {
            a.retire(b)
        }
        for r in &old.runs {
            if !self.runs.iter().any(|n| n.id == r.id) {
                r.retired.store(true, Ordering::Release)
            }
        }
        if let (Some(a), Some(b)) = (&self.forward, &old.forward) {
            a.retire(b, root)
        }
        for p in retire_log {
            let _ = crate::index::segments::retire_export_file(p);
        }
        for id in retire_maps {
            let _ = fs::remove_file(forward::meta(root, id));
        }
        for id in retire_manifests {
            let _ = fs::remove_file(manifest(root, id));
        }
        if prev == 0 && old.forward.is_some() && old.serial != self.serial {
            let _ = fs::remove_file(forward::meta(root, old.serial));
        }
        if prev == 0 && old.serial != 0 {
            let _ = fs::remove_file(manifest(root, old.serial));
        }
        #[cfg(test)]
        SAVE_NS.fetch_add(save_started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        Ok(())
    }
    pub(super) fn append_run(&mut self, root: &Path, rows: Rows) -> Result<()> {
        let n = rows.len() as u64;
        let mut iter = rows.into_iter();
        self.append_sorted(root, n, || Ok(iter.next()))
    }
    pub(super) fn append_sorted(
        &mut self,
        root: &Path,
        n: u64,
        next: impl FnMut() -> Result<Option<Pair>>,
    ) -> Result<()> {
        let Some(mut f) = self.forward.take() else {
            return self.write_run(root, 0, n, next);
        };
        let id = self.serial.checked_add(1).ok_or_else(limit)?;
        let mut hints = vec![];
        let mut levels = self.levels.take();
        let cache = self.cache.clone();
        let mut next = next;
        self.write_run(root, 0, n, || {
            let mut row = next()?;
            if row.as_ref().is_some_and(|(k, _)| k.first() == Some(&b'd')) {
                Arc::make_mut(&mut f).append(root, id, &mut hints, || {
                    if !row.as_ref().is_some_and(|(k, _)| k.first() == Some(&b'd')) {
                        return Ok(None);
                    }
                    Ok(std::mem::replace(&mut row, next()?))
                })?;
            }
            if let Some(l) = &mut levels {
                if row.as_ref().is_some_and(|(k, _)| k.first() == Some(&b'k')) {
                    Arc::make_mut(l).append(root, &cache, || {
                        if !row.as_ref().is_some_and(|(k, _)| k.first() == Some(&b'k')) {
                            return Ok(None);
                        }
                        if f.hinted {
                            let (k, v) = row.as_mut().unwrap();
                            forward::stamp(k.len(), v, &hints)?
                        }
                        Ok(std::mem::replace(&mut row, next()?))
                    })?;
                }
            }
            Ok(row)
        })?;
        if f.managed {
            #[cfg(test)]
            let gc_started = Instant::now();
            if f.accounted {
                let (p, l) = f.totals();
                let budget = if u128::from(p) * 5 > u128::from(l) * 8 { 4 } else { 1 };
                Arc::make_mut(&mut f).collect(root, budget, true)?;
            } else {
                Arc::make_mut(&mut f).collect_one(root)?;
            }
            #[cfg(test)]
            GC_NS.fetch_add(gc_started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        self.levels = levels;
        self.forward = Some(f);
        Ok(())
    }
    pub(super) fn write_run(
        &mut self,
        root: &Path,
        level: u8,
        n: u64,
        next: impl FnMut() -> Result<Option<Pair>>,
    ) -> Result<()> {
        self.emit_run(root, level, n, false, next)
    }
    fn emit_run(
        &mut self,
        root: &Path,
        level: u8,
        n: u64,
        resize_filter: bool,
        mut next: impl FnMut() -> Result<Option<Pair>>,
    ) -> Result<()> {
        self.serial = self.serial.checked_add(1).ok_or_else(limit)?;
        let id = self.serial;
        let p = path(root, id);
        let cap = if id == u64::MAX {
            FILTER_CAP / 4
        } else {
            FILTER_CAP * 3 / 4
        };
        let size = n.saturating_mul(10).div_ceil(8).min(cap as u64) as usize;
        #[cfg(test)]
        let key_only = std::env::var_os("KEY24").is_some();
        #[cfg(test)]
        let mut fixed = (key_only && root.ends_with("key-levels"))
            .then(|| KeyFilter::reserve(if level == 0 { size } else { 512 << 10 }));
        #[cfg(test)]
        let size = if key_only { 0 } else { size };
        // Bound hash scratch independently of estimated input rows. If it
        // fills, replay it into the original filter and continue streaming.
        const MAX_HASHES: usize = 1 << 20;
        let mut hashes =
            (resize_filter && size > 0).then(|| Vec::<u64>::with_capacity(n.min(MAX_HASHES as u64) as usize));
        let mut filter = Filter::new(size);
        let mut left = cap - filter.len();
        for r in self.runs.iter().rev() {
            let mut f = r.filter.lock().unwrap();
            if f.len() > left {
                *f = Filter::default()
            }
            left -= f.len()
        }

        let mut footer = std::io::BufWriter::with_capacity(16384, backlog::scratch(root)?);
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        static SCRATCH: Mutex<Vec<(Vec<u8>, Vec<u8>)>> = Mutex::new(Vec::new());
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let (mut meta, mut page) = SCRATCH
            .lock()
            .unwrap()
            .pop()
            .unwrap_or_else(|| (Vec::with_capacity(512), Vec::with_capacity(PAGE)));
        #[cfg(not(all(feature = "experimental-v42", feature = "codec-probe")))]
        let (mut meta, mut page) = (Vec::new(), Vec::new());
        let mut directory = None;
        let mut first = Vec::new();
        let keys = root.ends_with("key-levels");
        let mut certificate = (self.blind && !keys).then(counter::Certificate::default);
        let mut previous = Vec::new();
        let mut index = Restarts::default();
        let mut entries = 0usize;
        #[cfg(test)]
        let state_page = if keys && std::env::var_os("SUB24").is_some() {
            1024
        } else if std::env::var_os("PIPE_SMALL_STATE").is_some() {
            2048
        } else {
            PAGE
        };
        #[cfg(not(test))]
        let state_page = PAGE;
        let mut at = 0;
        let mut rows = 0;
        let mut meta_len = 0;
        let mut meta_crc = 0;
        let aligned26 = pages::aligned27(root);
        let framed = !aligned26 && cfg!(feature = "live-lz4") && level > 0 && self.blind && !self.clustered;
        disk::publish(root, &p, |w| {
            let mut flush = |b: &mut Vec<u8>, k: &mut Vec<u8>| -> std::io::Result<()> {
                if !b.is_empty() {
                    if framed {
                        *b = encode_frame(b)
                    }
                    if aligned26 && b.len() <= 4064 && at % 4068 == 0 {
                        let used = b.len() as u16;
                        b.resize(4064, 0);
                        b.extend(used.to_le_bytes());
                        b.extend(u16::MAX.to_le_bytes());
                    }
                    w.write_all(b)?;
                    meta.clear();
                    emit(&mut meta, k);
                    write_u32(&mut meta, b.len() as u32);
                    write_u32(&mut meta, checksum(b));
                    footer.write_all(&meta)?;
                    meta_len += meta.len() as u64;
                    meta_crc = dostoevsky_format::crc32c::update(meta_crc, &meta);
                    at += b.len() as u64;
                    b.clear()
                }
                Ok(())
            };
            while let Some((k, v)) = next().map_err(|_| std::io::Error::other("delta input failed verification"))? {
                let len = 8 + k.len() + v.len();
                if len > MAX_ROW {
                    return Err(std::io::Error::other("delta row exceeds cap"));
                }
                let target = if aligned26 {
                    4064
                } else if k.first() == Some(&b'k') {
                    state_page
                } else {
                    PAGE
                };
                if page.len() + len + 2 + 2 * (entries / 16 + 1) > target && !page.is_empty() {
                    index.write(&mut page);
                    flush(&mut page, &mut first)?;
                    entries = 0;
                    index.n = 0;
                }
                if entries.is_multiple_of(16) {
                    index.slots[index.n] = page.len() as u16;
                    index.n += 1;
                }
                entries += 1;
                if page.is_empty() {
                    first = if keys {
                        directory::separator(&previous, &k)
                    } else {
                        k.clone()
                    }
                }
                if k.first() == Some(&b'c') {
                    if let Some(c) = certificate.as_mut() {
                        c.observe(&k[1..], &v)
                            .map_err(|_| std::io::Error::other("counter certificate"))?;
                    }
                }
                #[cfg(test)]
                if let Some(f) = &mut fixed {
                    f.0.add(&k)
                }
                if hashes.as_ref().is_some_and(|h| h.len() == MAX_HASHES) {
                    for x in hashes.take().unwrap() {
                        filter.add_hash(x);
                    }
                }
                if let Some(hashes) = hashes.as_mut() {
                    let mut h = DefaultHasher::new();
                    k.hash(&mut h);
                    hashes.push(h.finish());
                } else {
                    filter.add(&k);
                }
                emit(&mut page, &k);
                emit(&mut page, &v);
                if keys {
                    previous = k
                }
                rows += 1;
            }
            if !page.is_empty() {
                index.write(&mut page)
            }
            flush(&mut page, &mut first)?;
            let mut staged = footer.into_inner().map_err(|e| e.into_error())?;
            staged.rewind()?;
            directory = Some(
                Directory::stream(root, staged, w, (at, meta_len, meta_crc), self.cache.clone(), 8 << 20)
                    .map_err(|e| std::io::Error::other(format!("footer verification: {e:?}")))?,
            );
            Ok(())
        })?;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        if meta.capacity() <= 4096 && page.capacity() <= 65536 {
            meta.clear();
            page.clear();
            let mut pool = SCRATCH.lock().unwrap();
            if pool.len() < 4 {
                pool.push((meta, page));
            }
        }
        let file = Arc::new(pages::input(&p).map_err(from_io)?);
        #[cfg(all(test, target_os = "linux", target_pointer_width = "64"))]
        if keys {
            if let Input::Native(f) = &*file {
                pipeline::random_advice(f).map_err(from_io)?;
            }
        }
        if let Some(hashes) = hashes {
            if hashes.len() as u64 != rows {
                return Err(bad());
            }
            drop(filter);
            filter = Filter::new(rows.saturating_mul(10).div_ceil(8).min(size as u64) as usize);
            for x in hashes {
                filter.add_hash(x);
            }
        }
        let fences = directory.ok_or_else(bad)?;
        self.runs.push(Arc::new(Run {
            certificate,
            id,
            level,
            indexed: true,
            framed,
            rows,
            path: p,
            retired: AtomicBool::new(false),
            file,
            fences,
            #[cfg(test)]
            fixed,
            filter: Mutex::new(filter),
            meta_len,
            meta_crc,
        }));
        Ok(())
    }
}
// One worker per writer. It has its own reserved staging ID and never
// publishes the root. Ordinary appends can extend the cut during the merge.
pub(in super::super) type Job = JoinHandle<Result<(Vec<Arc<Run>>, Arc<Run>)>>;
impl SegmentWriter {
    pub(super) fn service_delta(&self, slot: &mut Option<Arc<LiveCut>>, drain: bool) -> Result<()> {
        let mut pending = self.delta_job.lock().unwrap();
        loop {
            let cut = slot.as_ref().ok_or_else(bad)?;
            if let Some(job) = pending.as_ref() {
                if !drain && !job.is_finished() && cut.runs.len() < 32 {
                    return Ok(());
                }
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                let wait = Instant::now();
                let (inputs, mut output) = pending.take().unwrap().join().map_err(|_| bad())??;
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                mark429(0, wait);
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                let install = Instant::now();
                let Some(i) = cut
                    .runs
                    .windows(inputs.len())
                    .position(|w| w.iter().zip(&inputs).all(|(x, y)| Arc::ptr_eq(x, y)))
                else {
                    output.retired.store(true, Ordering::Release);
                    continue;
                };
                let mut next = cut.fork();
                next.serial = next.serial.checked_add(1).filter(|n| *n < u64::MAX).ok_or_else(limit)?;
                let run = Arc::get_mut(&mut output).ok_or_else(bad)?;
                let dest = path(&self.root, next.serial);
                pages::relocate(&run.path, &dest).map_err(from_io)?;
                run.path = dest;
                run.id = next.serial;
                File::open(&self.root).and_then(|d| d.sync_all()).map_err(from_io)?;
                #[cfg(test)]
                WRITTEN.fetch_add(output.size(), Ordering::Relaxed);
                next.runs.splice(i..i + inputs.len(), [output]);
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                mark429(1, install);
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                let saving = Instant::now();
                if let Err(e) = next.save(&self.root, cut) {
                    *slot = None;
                    return Err(e);
                }
                *slot = Some(Arc::new(next));
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                mark429(2, saving);
                continue;
            }
            let Some(group) = cut.runs.windows(FAN).find(|w| w.iter().all(|r| r.level == w[0].level)) else {
                return Ok(());
            };
            // A newer withdrawal in a suffix would otherwise be charged twice.
            // Enlarge the input only at an ordinary bottommost trigger.
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let fused = MODE4212.get() >= 16
                && cut.exact
                && cut.blind
                && !cut.clustered
                && cut.mem.is_empty()
                && Arc::ptr_eq(&group[0], &cut.runs[0])
                && cut.forward.as_ref().is_some_and(|f| f.accounted);
            #[cfg(not(all(feature = "experimental-v42", feature = "codec-probe")))]
            let fused = false;
            let inputs = if fused { cut.runs.clone() } else { group.to_vec() };
            let image = fused.then(|| cut.fork());
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if fused {
                FUSED16.set(FUSED16.get() + 1);
            }

            let cache = cut.cache.clone();
            let blind = cut.blind && !cut.clustered;
            let complete = cut.blind && Arc::ptr_eq(&cut.runs[0], &inputs[0]);
            let root = self.root.clone();
            *pending = Some(
                std::thread::Builder::new()
                    .name("delta-merge".into())
                    .spawn(move || {
                        let n = inputs.iter().map(|r| r.rows).sum();
                        let level = inputs[0].level.checked_add(1).ok_or_else(limit)?;
                        if let Some(mut image) = image {
                            image.serial = u64::MAX - 1;
                            image.settle_filtered(&root, true)?;
                            let mut out = image.runs.pop().ok_or_else(bad)?;
                            // The manifest owns the level. Keep the ordinary promotion.
                            Arc::get_mut(&mut out).ok_or_else(bad)?.level = level;
                            return Ok((inputs, out));
                        }
                        let mut scratch = LiveCut {
                            blind,
                            serial: u64::MAX - 1,
                            cache,
                            ..LiveCut::default()
                        };
                        let mut merger = Merge::new(&inputs)?;
                        let mut hints = complete.then(exact::Choices::default);
                        scratch.write_run(&root, level, n, || {
                            let pair = merger.read()?;
                            let Some(choices) = hints.as_mut() else { return Ok(pair) };
                            if let Some((k, mut v)) = pair {
                                if k.first() == Some(&b'c') {
                                    let counts = counter::absolute(&v)?;
                                    choices.offer(&k[1..], counts);
                                    v = counts.encode();
                                }
                                if k.as_slice() != b"z" {
                                    return Ok(Some((k, v)));
                                }
                                if merger.read()?.is_some() {
                                    return Err(bad());
                                }
                            }
                            // z is reserved after every other live row class.
                            let v = choices.encode();
                            hints = None;
                            Ok(Some((b"z".to_vec(), v)))
                        })?;
                        for r in &inputs {
                            *r.filter.lock().unwrap() = Filter::default();
                        }
                        Ok((inputs, scratch.runs.pop().ok_or_else(bad)?))
                    })
                    .map_err(from_io)?,
            );
            if !drain && cut.runs.len() < 32 {
                return Ok(());
            }
        }
    }
    /// Publish all outstanding tier merges. Does not change the selected journal cut.
    pub fn drain_delta(&self, ctx: &Context) -> Result<Arc<LiveCut>> {
        self.delta_snapshot(ctx)?;
        let mut slot = self.delta.lock().unwrap();
        self.service_delta(&mut slot, true)?;
        Ok(slot.as_ref().ok_or_else(bad)?.clone())
    }
}

#[cfg(test)]
pub(super) fn crash_point(phase: &str) {
    if std::env::var("DELTA_CHILD_CRASH").as_deref() == Ok(phase) && std::env::var_os("DELTA_CHILD_DIR").is_some() {
        std::process::Command::new("kill")
            .args(["-9", &std::process::id().to_string()])
            .status()
            .unwrap();
        panic!("SIGKILL failed")
    }
}
#[cfg(test)]
impl LiveCut {
    pub(super) fn layout(&self) -> (usize, usize, usize, usize) {
        (
            self.runs.len(),
            self.runs.iter().map(|r| r.fences.len()).sum(),
            self.runs.iter().map(|r| r.rows).sum::<u64>() as usize,
            self.runs.iter().map(|r| r.filter.lock().unwrap().len()).sum(),
        )
    }
}

#[cfg(test)]
impl LiveCut {
    pub(super) fn memory(&self, w: &SegmentWriter, phase: &str, rows: Option<&Rows>) {
        if std::env::var_os("DELTA_RSS").is_none() {
            return;
        }
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let field = |name: &str| {
            status
                .lines()
                .find(|s| s.starts_with(name))
                .and_then(|s| s.split_whitespace().nth(1))
                .unwrap_or("?")
        };
        let (active, frozen, hcache) = {
            let v = w.view.read().unwrap();
            let n = v.cache.lock().unwrap().values().map(|b| b.3.len()).sum::<usize>();
            (
                v.charge,
                v.frozen.as_ref().map_or(0, |a| a.iter().map(|m| m.charge).sum()),
                n,
            )
        };
        let hints = w.hints.lock().unwrap().as_ref().map_or(0, |h| h.charge());
        let shape = w.shape.lock().unwrap().charge();
        let clock = self
            .cache
            .lock()
            .unwrap()
            .0
            .iter()
            .flat_map(|s| s.slots.iter().flatten())
            .map(|s| s.data.len())
            .sum::<usize>();
        let rowbytes = rows.map_or(0, |m| {
            m.iter().map(|(k, v)| k.capacity() + v.capacity() + 48).sum::<usize>()
        });
        eprintln!("mem phase={phase} end={} rss_kib={} hwm_kib={} hints={hints} shape={shape} filters={} guides={} clock={clock} historical_cache={hcache} active={active} frozen={frozen} rowbytes={rowbytes}",self.head.count,field("VmRSS:"),field("VmHWM:"),self.layout().3,super::directory::used());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_clock_conflicts_and_file_identity() {
        let file = Arc::new(Input::Native(File::open(".").unwrap()));
        let other = Arc::new(Input::Native(File::open(".").unwrap()));
        let mut set = Set::default();
        for i in 0..4 {
            set.put(&file, i * SETS, Arc::new(vec![i as u8]));
        }
        for i in [0, 1, 0, 1, 2, 3] {
            assert_eq!(set.get(&file, i * SETS).unwrap()[0], i as u8);
            assert!(set.get(&other, i * SETS).is_none());
        }
        set.put(&file, 4 * SETS, Arc::new(vec![4]));
        assert_eq!((0..5).filter(|i| set.get(&file, i * SETS).is_some()).count(), 4);
        assert_eq!(set.get(&file, 4 * SETS).unwrap()[0], 4);
    }
}

#[test]
fn delta_filter_layout() {
    assert_eq!(size_of::<Line>(), 64);
    assert_eq!(std::mem::align_of::<Line>(), 64);
    for classic in [true, false] {
        let mut f = Filter::new(125000);
        f.classic = classic;
        for i in 0u64..100000 {
            f.add(&i.to_be_bytes())
        }
        assert!((0u64..100000).all(|i| !f.rejects(&i.to_be_bytes())));
        let false_hits = (100000u64..200000).filter(|i| !f.rejects(&i.to_be_bytes())).count();
        eprintln!("classic={classic} false_hits={false_hits}/100000");
        assert!(false_hits < 2500);
    }
}
#[test]
fn delta_filter_control() -> Result<()> {
    if std::env::var_os("FILTER_CONTROL").is_none() {
        return Ok(());
    }
    let root = super::super::super::tests::temp_store_dir("filter-control");
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut cut = LiveCut::default();
    const N: u64 = 800_000;
    for j in 0..9u64 {
        let mut i = 0;
        cut.append_sorted(&root, N, || {
            if i == N {
                return Ok(None);
            }
            let k = id_key(b't', (i * 18 + j * 2) as u32);
            i += 1;
            Ok(Some((k, vec![1; 4])))
        })?;
    }
    for mode in ["classic", "blocked", "bypass"] {
        for (j, r) in cut.runs.iter().enumerate() {
            let mut filter = Filter::new(if mode == "bypass" { 0 } else { 1_000_000 });
            filter.classic = mode == "classic";
            if mode != "bypass" {
                for i in 0..N {
                    filter.add(&id_key(b't', (i * 18 + j as u64 * 2) as u32))
                }
            }
            *r.filter.lock().unwrap() = filter;
        }
        for (name, gap, offset) in [("cluster", 2, 1), ("spread", 3500, 1), ("present", 3500, 0)] {
            let mut times = vec![];
            for _ in 0..9 {
                LEAVES.with(|s| *s.borrow_mut() = [0; 7]);
                let t = Instant::now();
                let got = cut.resolve((0..4096).map(|i| id_key(b't', i * gap + offset)))?;
                times.push((t.elapsed().as_micros(), LEAVES.with(|s| *s.borrow())));
                assert_eq!(got.len(), if offset == 0 { 4096 } else { 0 });
            }
            times.sort_unstable();
            eprintln!(
                "mode={mode} shape={name} median_us={} leaf={:?}",
                times[4].0, times[4].1
            );
        }
    }
    drop(cut);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(test)]
impl Run {
    pub(super) fn size(&self) -> u64 {
        self.file.byte_len().unwrap()
    }
}

#[test]
fn restart_lookup_matches_sorted_cursor() -> Result<()> {
    let mut buf = vec![];
    let mut oracle = Rows::new();
    for i in 0u16..195 {
        let k = (2 * i).to_be_bytes().to_vec();
        let v = vec![i as u8; (i as usize) % 9];
        emit(&mut buf, &k);
        emit(&mut buf, &v);
        oracle.insert(k, v);
    }
    let mut r = Restarts::default();
    let mut cursor = Cursor::new(&buf);
    for i in 0..195 {
        if i % 16 == 0 {
            r.slots[r.n] = cursor.pos as u16;
            r.n += 1
        }
        field(&mut cursor)?;
        field(&mut cursor)?;
    }
    let mut framed = buf.clone();
    r.write(&mut framed);
    let (r, n) = Restarts::parse(&framed)?;
    assert_eq!(n, buf.len());
    for i in 0u16..420 {
        let k = i.to_be_bytes();
        assert_eq!(
            exact(&buf, r.start(&buf, &k, &mut 0)?, &k)?,
            oracle.get(&k[..]).map(Vec::as_slice)
        );
    }
    assert!(Restarts::parse(&framed[..framed.len() - 1]).is_err());
    assert!(Restarts::parse(&u32::MAX.to_le_bytes()).is_err());
    let long = vec![7; 900];
    buf.clear();
    emit(&mut buf, &long);
    emit(&mut buf, b"ok");
    let index = Restarts::default();
    assert_eq!(exact(&buf, index.start(&buf, &long, &mut 0)?, &long)?, Some(&b"ok"[..]));
    Ok(())
}

#[test]
fn quantile_bimodal_counterexample() {
    let u = 4096usize;
    // An ideal resident fence table. Two narrow intervals separated by one large gap.
    let leaves: Vec<_> = (0..u).map(|i| if i < u / 2 { 0 } else { 3000 }).collect();
    let q: Vec<_> = (0..8).map(|i| leaves[i * (u - 1) / 7]).collect();
    let estimate: usize = q.windows(2).map(|p| (u / 7).min(p[1] - p[0] + 1)).sum();
    assert_eq!(estimate, 591);
    assert!(estimate > u / 8);
    assert_eq!(leaves.iter().collect::<BTreeSet<_>>().len(), 2);
}
#[test]
fn ordered_and_clock_match_with_gaps() -> Result<()> {
    let root = super::super::super::tests::temp_store_dir("clock-ordered");
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut cut = LiveCut::default();
    let mut rows = Rows::new();
    for i in 0..3000u32 {
        let n = if i == 131 { 7000 } else { i as usize % 41 };
        rows.insert(id_key(b't', 2 * i), vec![i as u8; n]);
    }
    cut.append_run(&root, rows.clone())?;
    let r = &cut.runs[0];
    *r.filter.lock().unwrap() = Filter::default();
    for stride in [1, 37, 501] {
        let mut cursor = r.ordered();
        for i in (0..6100).step_by(stride) {
            let key = id_key(b't', i);
            let expected = rows.get(&key).cloned();
            assert_eq!(r.lookup(&key, &cut, 0)?, expected);
            assert_eq!(cursor.find(&key)?, expected);
        }
    }
    drop(cut);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn legacy_and_restart_pages_share_one_root() -> Result<()> {
    let dir = super::super::super::tests::temp_store_dir("mixed9");
    let w = SegmentWriter::open(&dir, &Context::background())?;
    let root = &w.root;
    dostoevsky_core::goos::mkdir_all(root).map_err(from_io)?;
    let mut data = vec![];
    emit(&mut data, b"k1");
    emit(&mut data, b"one");
    let mut meta = vec![];
    emit(&mut meta, b"k1");
    write_u32(&mut meta, data.len() as u32);
    write_u32(&mut meta, checksum(&data));
    data.extend(&meta);
    fs::write(path(root, 1), data).map_err(from_io)?;
    let mut m = disk::identity(root)?;
    write_u64(&mut m, 0);
    m.extend([0; 32]);
    write_u32(&mut m, 0);
    write_u64(&mut m, 1);
    m.push(0);
    write_u64(&mut m, 1);
    write_u64(&mut m, meta.len() as u64);
    write_u32(&mut m, checksum(&meta));
    fs::write(manifest(root, 1), &m).map_err(from_io)?;
    let mut b = b"DLIVE003".to_vec();
    write_u64(&mut b, 1);
    b.extend(sha256::digest(&m));
    b.resize(60, 0);
    disk::finish(&mut b);
    fs::write(root.join("DELTA"), b).map_err(from_io)?;
    let old = LiveCut::load(root)?;
    let mut next = old.fork();
    next.append_run(root, Rows::from([(b"k2".to_vec(), b"two".to_vec())]))?;
    next.save(root, &old)?;
    let mixed = LiveCut::load(root)?;
    assert!(!mixed.runs[0].indexed && mixed.runs[1].indexed);
    assert_eq!(mixed.get(b"k1")?.unwrap(), b"one");
    assert_eq!(mixed.get(b"k2")?.unwrap(), b"two");
    assert_eq!(old.get(b"k2")?, None);
    drop(w);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[cfg(test)]
thread_local! {pub(super) static TRAFFIC:std::cell::Cell<[u64;4]>=const{std::cell::Cell::new([0;4])};}
#[cfg(test)]
fn loaded(key: &[u8]) {
    TRAFFIC.with(|v| {
        let mut t = v.get();
        t[match key.first() {
            Some(b'k' | b's') => 0,
            Some(b'd') => 1,
            Some(b'c') => 2,
            _ => 3,
        }] += 1;
        v.set(t)
    })
}
#[cfg(test)]
pub(super) static WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(super) static BUILD_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(super) static LEVEL_MERGE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(super) static SAVE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(super) static GC_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// Background fallback after reopen or ring overflow. Only this all-run
// counter stream has a complete prefix for every term.
pub(super) fn counters(
    cut: &LiveCut,
    ctx: &Context,
    cursor: &[u8],
    mut visit: impl FnMut(&[u8], Counts) -> bool,
) -> Result<()> {
    if !cut.mem.is_empty() {
        return Err(bad());
    }
    let key = mask(b'c', cursor);
    let mut merge = Merge::starting(&cut.runs, &key)?;
    while let Some((k, v)) = merge.read()? {
        ctx.err()?;
        if k <= key {
            continue;
        }
        if k.first() != Some(&b'c') {
            break;
        }
        if k.len() < 3 || k[1] as usize + 2 != k.len() {
            return Err(bad());
        }
        if !visit(&k[1..], counter::absolute(&v)?) {
            break;
        }
    }
    Ok(())
}
#[test]
fn compressed_leaf_codec_bounds_and_tournament_order() -> Result<()> {
    for b in [vec![0; 4096], (0..127u8).collect(), vec![3; 8192]] {
        let encoded = encode_frame(&b);
        assert_eq!(decode_frame(&encoded)?, b);
    }
    for broken in [&[2][..], &[1, 255, 255, 255, 255], &[1, 32, 0, 0, 0, 9], &[0]] {
        assert!(decode_frame(broken).is_err())
    }
    for n in 1..=19 {
        let mut heads: Vec<_> = (0..n).map(|i| Some((vec![(i % 3) as u8], vec![]))).collect();
        let mut t = Tournament::new(&heads);
        let mut order: Vec<_> = (0..n).collect();
        order.sort_by_key(|i| i % 3);
        for i in order {
            assert_eq!(t.winner, i);
            heads[i] = None;
            t.replay(&heads);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn wave_debt(c: &LiveCut) -> Result<(u64, u64, u64, u64, u64)> {
    scan_debt(c, &mut BTreeMap::new())
}
pub(super) fn scan_debt(c: &LiveCut, selected: &mut BTreeMap<Vec<u8>, Counts>) -> Result<(u64, u64, u64, u64, u64)> {
    let mut slack = 0;
    let mut iter = Merge::starting(&c.runs, b"c")?;
    let (mut max, mut dead, mut dirty, mut seen) = (0, 0, 0, 0);
    while let Some((k, v)) = iter.read()? {
        if k.first() != Some(&b'c') {
            break;
        }
        let n = counter::absolute(&v)?;
        seen += 1;
        slack += u64::from(n.exceeds_slack());
        if let Some(ratio) = n.physical.saturating_mul(1000).checked_div(n.live) {
            max = max.max(ratio)
        } else if n.physical > 0 {
            dead += 1
        }
        if n.needs_purge() {
            dirty += 1;
            if selected.len() < 64 {
                selected.insert(k[1..].to_vec(), n);
            }
        }
    }
    Ok((max, dead, dirty, seen, slack))
}

// One ordered merge for all exact terms. No per-term root switches.
// Every counter is checked against the posting stream and the same live cut.
impl LiveCut {
    pub(super) fn settle_stream(&mut self, root: &Path) -> Result<()> {
        self.settle_filtered(root, false)
    }
    pub(super) fn settle_filtered(&mut self, root: &Path, elide: bool) -> Result<()> {
        let f = self.forward.clone().filter(|f| f.accounted).ok_or_else(bad)?;
        if !self.mem.is_empty() || !self.blind || !self.exact {
            return Err(bad());
        }
        let inputs = std::mem::take(&mut self.runs);
        let mut stream = Merge::new(&inputs)?;
        let mut checks = Merge::starting(&inputs, b"c")?;
        let mut current = Vec::new();
        let mut expected = Counts::default();
        let mut observed = Counts::default();
        let mut last = None;
        let mut finish = false;
        let mut exhausted = false;
        let estimate = inputs.iter().map(|r| r.rows).sum();
        self.emit_run(root, 1, estimate, elide, || loop {
            if finish {
                return Ok(None);
            }
            let pair = stream.read()?;
            if pair.as_ref().is_none_or(|(k, _)| k.as_slice() >= b"r") {
                if observed != expected {
                    return Err(bad());
                }
                if !exhausted {
                    while let Some((k, v)) = checks.read()? {
                        if k.first() != Some(&b'c') {
                            break;
                        }
                        if counter::absolute(&v)? != Counts::default() {
                            return Err(bad());
                        }
                    }
                    exhausted = true;
                }
                if pair.is_none() {
                    finish = true;
                    return Ok(None);
                }
            }
            let (key, mut val) = pair.ok_or_else(bad)?;
            match key.first() {
                Some(b'c') => {
                    let mut n = counter::absolute(&val)?;
                    // The independent checks stream still validates every physical posting,
                    // including terms omitted from this complete replacement image.
                    if elide && n.live == 0 {
                        continue;
                    }
                    n.physical = n.live;
                    return Ok(Some((key, n.encode())));
                }
                Some(b'q') => {
                    let width = 2 + usize::from(*key.get(1).ok_or_else(bad)?);
                    if key.len() == width {
                        continue;
                    }
                    if key.len() != width + 16 || val.is_empty() || val.len() % 8 != 0 {
                        return Err(bad());
                    }
                    let term = &key[1..width];
                    if term != current {
                        if observed != expected {
                            return Err(bad());
                        }
                        loop {
                            let (k, v) = checks.read()?.ok_or_else(bad)?;
                            if k.first() != Some(&b'c') || &k[1..] > term {
                                return Err(bad());
                            }
                            expected = counter::absolute(&v)?;
                            if &k[1..] == term {
                                break;
                            }
                            if expected != Counts::default() {
                                return Err(bad());
                            }
                        }
                        current = term.to_vec();
                        observed = Counts::default();
                        last = None;
                    }
                    let mut w = 0;
                    for p in (0..val.len()).step_by(8) {
                        let off = number(&val[p..p + 8])?;
                        if last.is_some_and(|n| n >= off) {
                            return Err(bad());
                        }
                        last = Some(off);
                        observed.physical += 1;
                        if f.live(off) {
                            observed.live += 1;
                            val.copy_within(p..p + 8, w);
                            w += 8;
                        }
                    }
                    if w == 0 {
                        continue;
                    }
                    val.truncate(w);
                    return Ok(Some((key, val)));
                }
                Some(b'z' | b'a') => continue,
                _ => return Ok(Some((key, val))),
            }
        })?;
        self.candidates = Arc::default();
        Ok(())
    }
}

// The exact scan remains authoritative when in-memory bounds are missing,
// including after reopen. At most 128 candidates per resident run.
pub(super) fn slack_plan(c: &LiveCut, selected: &mut BTreeMap<Vec<u8>, Counts>) -> Result<bool> {
    let bound = c
        .runs
        .iter()
        .try_fold(0u64, |sum, r| sum.checked_add(r.certificate.as_ref()?.omitted));
    if bound.is_some_and(|n| n <= 32) && c.runs.len() <= 32 {
        let mut ids = std::collections::BTreeSet::new();
        for r in &c.runs {
            for std::cmp::Reverse((_, id)) in &r.certificate.as_ref().unwrap().terms {
                ids.insert(id);
            }
        }
        for id in ids {
            let n = c.resolve_count(&mask(b'c', id))?;
            if n.exceeds_slack() {
                selected.insert(id.clone(), n);
            }
            if selected.len() > 64 {
                return Ok(false);
            }
        }
    } else {
        let mut iter = Merge::starting(&c.runs, b"c")?;
        while let Some((key, v)) = iter.read()? {
            if key[0] != b'c' {
                break;
            }
            let n = counter::absolute(&v)?;
            if n.exceeds_slack() {
                selected.insert(key[1..].to_vec(), n);
            }
            if selected.len() > 64 {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
thread_local! {pub(super) static SERVICE429:std::cell::Cell<[u64;4]>=const{std::cell::Cell::new([0;4])};}
#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
fn mark429(index: usize, at: Instant) {
    let mut m = SERVICE429.get();
    m[index] += at.elapsed().as_nanos() as u64;
    if index == 0 {
        m[3] += 1;
    }
    SERVICE429.set(m);
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
impl LiveCut {
    pub(super) fn quantities(&self) -> [u64; 2] {
        [
            self.runs.iter().map(|r| r.rows).sum(),
            self.runs.iter().map(|r| r.filter.lock().unwrap().len() as u64).sum(),
        ]
    }
    pub(super) fn recount_filter(&self) -> Result<()> {
        if self.runs.len() != 1 {
            return Err(bad());
        }
        let r = &self.runs[0];
        let mut scan = r.scan(b"");
        let mut filter = Filter::new(r.rows.saturating_mul(10).div_ceil(8).min((FILTER_CAP * 3 / 4) as u64) as usize);
        let mut n = 0;
        while let Some((key, _)) = scan.read()? {
            filter.add(&key);
            n += 1;
        }
        if n != r.rows {
            return Err(bad());
        }
        *r.filter.lock().unwrap() = filter;
        Ok(())
    }
}
