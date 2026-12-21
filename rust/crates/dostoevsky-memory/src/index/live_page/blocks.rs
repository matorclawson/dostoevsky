//! Bounded windows on the existing immutable v6 catalog and dictionary. No
//! on-disk migration. Short/truncated reads fail instead of faulting a mapping.
use super::*;

const STRIDE: usize = 8;
const MAX_BLOCK: usize = 4 << 20;
const TABLE_LIMIT: usize = 16 << 20;
fn malformed() -> Error {
    invalid("invalid or incomplete live index")
}
fn overflow() -> Error {
    dostoevsky_core::node::limit()
}
fn io(e: std::io::Error) -> Error {
    dostoevsky_core::node::from_io(e)
}

// Parse variable-length records using a reusable sliding window. A split
// record is retried from its start, never from a guessed byte boundary.
struct Scan {
    file: File,
    buf: Vec<u8>,
    base: u64,
    pos: usize,
    end: u64,
}
impl Scan {
    fn new(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(io)?;
        let end = file.metadata().map_err(io)?.len();
        Ok(Self {
            file,
            buf: Vec::new(),
            base: 0,
            pos: 0,
            end,
        })
    }
    fn at(&self) -> u64 {
        self.base + self.pos as u64
    }
    fn parse<T>(&mut self, decode: impl Fn(&mut Cursor<'_>) -> Option<T>) -> Result<T> {
        loop {
            let mut c = Cursor::new(&self.buf[self.pos..]);
            if let Some(value) = decode(&mut c) {
                self.pos += c.pos;
                return Ok(value);
            }
            if self.base + self.buf.len() as u64 == self.end {
                return Err(malformed());
            }
            let left = self.buf.len() - self.pos;
            if left >= MAX_BLOCK {
                return Err(overflow());
            }
            self.base = self.at();
            self.buf.copy_within(self.pos.., 0);
            self.pos = 0;
            let want = (left * 2).clamp(65536, MAX_BLOCK).min((self.end - self.base) as usize);
            self.buf.resize(want, 0);
            self.file
                .read_exact_at(&mut self.buf[left..], self.base + left as u64)
                .map_err(io)?;
        }
    }
}
fn string(c: &mut Cursor<'_>) -> Option<()> {
    let n = c.u32()? as usize;
    std::str::from_utf8(c.take(n)?).ok()?;
    Some(())
}
fn optional(c: &mut Cursor<'_>) -> Option<()> {
    match c.u8()? {
        0 => Some(()),
        1 => {
            c.u64()?;
            Some(())
        }
        _ => None,
    }
}
fn skip_meta(c: &mut Cursor<'_>, catalog: bool) -> Option<i64> {
    let off = c.i64()?;
    c.u64()?;
    for _ in 0..4 {
        string(c)?;
    }
    if catalog {
        c.u32()?;
    }
    optional(c)?;
    match c.u8()? {
        0 => (),
        1 => string(c)?,
        _ => return None,
    }
    optional(c)?;
    for _ in 0..c.u32()? {
        string(c)?;
    }
    string(c)?;
    Some(off)
}
fn skip_term(c: &mut Cursor<'_>) -> Option<()> {
    let n = c.u8()? as usize;
    if n == 0 || n > MAX_TERM_BYTES {
        return None;
    }
    c.take(n + 12)?;
    Some(())
}
fn dict_row(c: &mut Cursor<'_>) -> Option<DictEntry> {
    let len = c.u8()? as usize;
    Some(DictEntry {
        term: c.take(len)?.to_vec(),
        postings_offset: c.u64()?,
        doc_freq: c.u32()?,
    })
}

struct Blocks {
    file: File,
    count: usize,
    starts: Vec<u64>,
}
impl Blocks {
    fn build(mut scan: Scan, count: usize, skip: impl Fn(&mut Cursor<'_>) -> Option<()>) -> Result<Self> {
        let blocks = count.div_ceil(STRIDE);
        if blocks + 1 > TABLE_LIMIT / 8 {
            return Err(overflow());
        }
        let mut starts = Vec::with_capacity(blocks + 1);
        for i in 0..count {
            if i % STRIDE == 0 {
                starts.push(scan.at());
            }
            scan.parse(&skip)?;
            if scan.at() - starts[i / STRIDE] > MAX_BLOCK as u64 {
                return Err(overflow());
            }
        }
        if scan.at() != scan.end {
            return Err(malformed());
        }
        starts.push(scan.end);
        Ok(Self {
            file: scan.file,
            count,
            starts,
        })
    }
    fn get<T>(
        &self,
        id: usize,
        skip: impl Fn(&mut Cursor<'_>) -> Option<()>,
        parse: impl Fn(&mut Cursor<'_>) -> Option<T>,
    ) -> Result<T> {
        if id >= self.count {
            return Err(malformed());
        }
        let block = id / STRIDE;
        let start = self.starts[block];
        let mut bytes = vec![0; (self.starts[block + 1] - start) as usize];
        self.file.read_exact_at(&mut bytes, start).map_err(io)?;
        let mut c = Cursor::new(&bytes);
        for _ in 0..id % STRIDE {
            skip(&mut c).ok_or_else(malformed)?;
        }
        parse(&mut c).ok_or_else(malformed)
    }
    fn find<T>(
        &self,
        get: impl Fn(usize) -> Result<T>,
        compare: impl Fn(&T) -> std::cmp::Ordering,
    ) -> Result<Option<T>> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let item = get(mid)?;
            match compare(&item) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Ok(Some(item)),
            }
        }
        Ok(None)
    }
}
fn invalidations(path: &Path, count: u64) -> Result<Vec<u64>> {
    let mut scan = Scan::new(path)?;
    let n = scan.parse(|c| {
        if c.take(8)? != crate::state::STATE_MAGIC {
            return None;
        }
        c.u32()
    })? as usize;
    if n as u64 != count {
        return Err(malformed());
    }
    let words = n.div_ceil(64);
    if words > TABLE_LIMIT / 8 {
        return Err(overflow());
    }
    let mut bits = vec![0u64; words];
    for i in 0..n {
        let (offset, sup) = scan.parse(|c| {
            let off = skip_meta(c, false)?;
            let sup = match c.u8()? {
                0 => false,
                1 => {
                    c.u64()?;
                    true
                }
                _ => return None,
            };
            Some((off, sup))
        })?;
        if offset != i as i64 {
            return Err(malformed());
        }
        if sup {
            bits[i / 64] |= 1 << (i % 64);
        }
    }
    if scan.parse(|c| c.u32())? as usize != words {
        return Err(malformed());
    }
    for word in &bits {
        if scan.parse(|c| c.u64())? != *word {
            return Err(malformed());
        }
    }
    if scan.at() != scan.end {
        return Err(malformed());
    }
    Ok(bits)
}

pub(super) struct Prefix {
    dir: PathBuf,
    pub(super) stamps: DiskStamps,
    pub(super) catalog: CatalogData,
    documents: Blocks,
    terms: Blocks,
    invalid: Vec<u64>,
}
impl Prefix {
    pub(super) fn open(node: &Node, dir: &Path) -> Result<Self> {
        node.check_store_dir(dir)?;
        let reader = IndexReader::new(dir);
        let stamps = reader.read_disk_stamps().ok_or_else(malformed)?;
        let token = verified_manifest(dir).ok_or_else(malformed)?;
        let files = index_dir_path(dir);
        let mut scan = Scan::new(&files.join(CATALOG_FILE))?;
        let (catalog, count) = scan.parse(catalog_header)?;
        let cut = catalog.snapshot_count;
        if catalog.token() != token || cut > i64::MAX as u64 || count as u64 > cut {
            return Err(malformed());
        }
        if cut > 0
            && (catalog.segments.is_empty()
                || !verify_segment_pins(dir, &catalog.segments)
                || read_anchor(node, 0)? != catalog.first_anchor
                || read_anchor(node, cut as i64 - 1)? != catalog.last_anchor)
        {
            return Err(malformed());
        }
        let documents = Blocks::build(scan, count, |c| {
            let off = skip_meta(c, true)?;
            (off >= 0 && (off as u64) < cut).then_some(())
        })?;
        let mut dict = Scan::new(&files.join(DICT_FILE))?;
        let terms = dict.parse(|c| {
            if c.take(8)? != DICT_MAGIC {
                return None;
            }
            c.u32()
        })?;
        let terms = Blocks::build(dict, terms as usize, skip_term)?;
        let invalid = invalidations(&files.join(STATE_FILE), cut)?;
        let out = Self {
            dir: files,
            stamps,
            catalog,
            documents,
            terms,
            invalid,
        };
        if !out.current() {
            return Err(malformed());
        }
        Ok(out)
    }
    pub(super) fn current(&self) -> bool {
        let s = &self.stamps;
        [
            (MANIFEST_FILE, &s.manifest_stamp),
            (CATALOG_FILE, &s.catalog_stamp),
            (DICT_FILE, &s.dict_stamp),
            (POSTINGS_FILE, &s.postings_stamp),
            (STATE_FILE, &s.state_stamp),
        ]
        .iter()
        .all(|(file, stamp)| FileStamp::of_path(&self.dir.join(file)).ok().as_ref() == Some(*stamp))
    }
    pub(super) fn get(&self, id: usize) -> Result<CatalogEntry> {
        self.documents.get(id, |c| skip_meta(c, true).map(|_| ()), catalog_row)
    }
    pub(super) fn live(&self, offset: i64) -> Result<bool> {
        let i = usize::try_from(offset).map_err(|_| malformed())?;
        if offset as u64 >= self.catalog.snapshot_count {
            return Err(malformed());
        }
        Ok(self.invalid[i / 64] & (1 << (i % 64)) == 0)
    }
    pub(super) fn prior(&self, key: &str) -> Result<u64> {
        Ok(self
            .documents
            .find(|i| self.get(i), |e| e.key.as_str().cmp(key))?
            .map_or(0, |e| e.order))
    }
    pub(super) fn term(&self, t: &str) -> Result<Option<DictEntry>> {
        self.terms.find(
            |i| self.terms.get(i, skip_term, dict_row),
            |e| e.term.as_slice().cmp(t.as_bytes()),
        )
    }
}
