use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
const BLOCK: u64 = 65536;
const PAGE: u64 = 4096;
const CAP: usize = 16 << 20;
fn step(base: u64, len: u64) -> Result<u64> {
    base.checked_add(len.max(1))
        .and_then(|n| n.checked_add(4095))
        .map(|n| n & !4095)
        .ok_or_else(bad)
}
pub(super) enum Part {
    Disk(PathBuf),
    Bounded(PathBuf, u64, u64, u64),
    Stream(Box<dyn Read + Send>),
    Bytes(Vec<u8>),
}
#[derive(Clone)]
struct Row {
    base: u64,
    len: u64,
    hash: String,
}
fn row(name: &str, r: &Row, g: u64) -> String {
    let role = if name.starts_with("live/tables/") {
        "table"
    } else if name.starts_with("live/forward/") {
        "forward"
    } else if name.starts_with("live/manifests/") {
        "manifest"
    } else {
        name.split('/').next().unwrap()
    };
    format!(
        r#"{{"path":"{name}","role":"{role}","generation":"{g}","base":"{}","length":"{}","sha256":"{}"}}"#,
        r.base, r.len, r.hash
    )
}
fn header(g: u64, id: &str, h: &Snapshot, n: usize, size: u64) -> String {
    let cut = format!(r#"{{"count":"{}","chain":"{}"}}"#, h.count, sha256::hex(&h.chain));
    format!(
        r#"{{"format":"DOSTF001","generation":"{g}","store_id":"{id}","topic":"memory","partition":"0","J":{cut},"H":{cut},"L":{cut},"packed_history":{cut},"packed_live":{cut},"formats":["AUTH64K1","DLIVE016","DMRUN006","DOST0003"],"codecs":["lz4","raw","zstd"],"entry_count":"{n}","payload_bytes":"{size}"}}"#
    )
}
fn hash_bytes(b: &[u8]) -> [u8; 32] {
    let mut h = sha256::Hasher::accelerated();
    h.write(b);
    h.sum()
}
fn digest(b: &[u8]) -> String {
    sha256::hex(&hash_bytes(b))
}
fn auth(i: u64) -> String {
    format!("zz-auth/{i:016x}")
}
fn hash_page(f: &File, end: u64, i: u64, block: u64) -> Result<[u8; 4096]> {
    let mut page = [0; 4096];
    let mut b = vec![0; block as usize];
    for (j, d) in page.chunks_exact_mut(32).enumerate() {
        let at = (i * 128 + j as u64) * block;
        if at >= end {
            break;
        }
        let s = &mut b[..block.min(end - at) as usize];
        f.read_exact_at(s, at).map_err(from_io)?;
        d.copy_from_slice(&hash_bytes(s));
    }
    Ok(page)
}
pub(super) fn pack(f: File, g: u64, id: &str, h: &Snapshot, parts: BTreeMap<String, Part>) -> Result<String> {
    let mut w = BufWriter::new(f);
    let mut rows = BTreeMap::new();
    let mut base = 0;
    let mut buf = vec![0; 65536];
    // Produce authentication digests during the payload pass, including padding.
    // Keep at most CAP bytes of digests. Larger bundles use the bounded reread.
    let mut pages = Some(Vec::<[u8; 32]>::new());
    let mut pending = Vec::with_capacity(BLOCK as usize);
    let mut feed = |mut bytes: &[u8]| {
        while !bytes.is_empty() && pages.is_some() {
            let n = bytes.len().min(BLOCK as usize - pending.len());
            pending.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if pending.len() == BLOCK as usize {
                if let Some(ref mut hashes) = pages {
                    if hashes.len() >= CAP / 32 {
                        pages = None;
                    } else {
                        hashes.push(hash_bytes(&pending));
                    }
                }
                pending.clear();
            }
        }
    };
    for (name, p) in parts {
        let mut reader: Box<dyn Read + Send> = match p {
            Part::Disk(p) => Box::new(file(&p)?),
            Part::Bounded(path, dev, ino, len) => {
                let f = file(&path)?;
                let m = f.metadata().map_err(from_io)?;
                require((m.dev(), m.ino()) == (dev, ino) && m.len() >= len)?;
                Box::new(f.take(len))
            }
            Part::Stream(r) => r,
            Part::Bytes(b) => Box::new(io::Cursor::new(b)),
        };
        let mut hash = sha256::Hasher::accelerated();
        let mut len = 0;
        loop {
            let n = reader.read(&mut buf).map_err(from_io)?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n]).map_err(from_io)?;
            feed(&buf[..n]);
            hash.write(&buf[..n]);
            len += n as u64;
        }
        let next = step(base, len)?;
        feed(&[0; 4096][..(next - base - len) as usize]);
        w.write_all(&[0; 4096][..(next - base - len) as usize])
            .map_err(from_io)?;
        rows.insert(
            name,
            Row {
                base,
                len,
                hash: sha256::hex(&hash.sum()),
            },
        );
        base = next;
    }
    w.flush().map_err(from_io)?;
    let end = base;
    if !pending.is_empty() {
        if let Some(ref mut hashes) = pages {
            if hashes.len() >= CAP / 32 {
                pages = None;
            } else {
                hashes.push(hash_bytes(&pending));
            }
        }
    }
    for i in 0..end.div_ceil(BLOCK * 128) {
        let b = if let Some(ref hashes) = pages {
            let mut page = [0; 4096];
            for (dst, hash) in page.chunks_exact_mut(32).zip(&hashes[i as usize * 128..]) {
                dst.copy_from_slice(hash);
            }
            page
        } else {
            hash_page(w.get_ref(), end, i, BLOCK)?
        };
        w.write_all(&b).map_err(from_io)?;
        rows.insert(
            auth(i),
            Row {
                base,
                len: PAGE,
                hash: digest(&b),
            },
        );
        base += PAGE;
    }
    let mut inv = header(g, id, h, rows.len(), rows.values().map(|r| r.len).sum());
    inv.push('\n');
    for (k, r) in rows {
        inv.push_str(&row(&k, &r, g));
        inv.push('\n');
        require(inv.len() <= CAP)?;
    }
    let hash = hash_bytes(inv.as_bytes());
    for bytes in [
        inv.as_bytes(),
        b"DOSTF001",
        &g.to_le_bytes(),
        &base.to_le_bytes(),
        &(inv.len() as u64).to_le_bytes(),
        &hash,
    ] {
        w.write_all(bytes).map_err(from_io)?;
    }
    w.flush().map_err(from_io)?;
    w.get_ref().sync_all().map_err(from_io)?;
    Ok(sha256::hex(&hash))
}
// Only the exact encoder grammar is accepted. Rebuilding every line catches
// duplicates, reordered or unknown fields, escapes and noncanonical numbers.
fn field<'a>(line: &'a str, k: &str) -> Result<&'a str> {
    line.split_once(&format!("\"{k}\":\""))
        .and_then(|(_, s)| s.split_once('"'))
        .map(|x| x.0)
        .ok_or_else(bad)
}
fn integer(line: &str, k: &str) -> Result<u64> {
    field(line, k)?.parse().map_err(|_| bad())
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase())
}
fn parse_row(line: &str, g: u64) -> Result<(String, Row)> {
    let path = field(line, "path")?;
    require(
        path.len() <= 4096
            && path.split('/').all(|s| {
                !s.is_empty()
                    && !s.starts_with('.')
                    && s.bytes().all(|x| x.is_ascii_alphanumeric() || b"_-.".contains(&x))
            }),
    )?;
    let r = Row {
        base: integer(line, "base")?,
        len: integer(line, "length")?,
        hash: field(line, "sha256")?.into(),
    };
    require(valid_hash(&r.hash) && row(path, &r, g) == line)?;
    Ok((path.into(), r))
}
type CacheSlot = Option<(u64, Arc<[u8]>)>;
pub(super) struct Archive {
    file: Arc<File>,
    rows: BTreeMap<String, Row>,
    end: u64,
    cache: Vec<Mutex<CacheSlot>>,
    windows: Vec<Mutex<CacheSlot>>,
    pub(super) by_class: [AtomicU64; 16],
    pub(super) ns: [AtomicU64; 8],
    pub(super) timing: bool,
    pub(super) block_size: u64,
    counts: [AtomicU64; 4],
    inventory_bytes: u64,
    cache_windows: bool,
    width: u64,
    pub head: Snapshot,
    pub root: String,
    pub generation: u64,
    pub id: String,
}
impl Archive {
    pub fn load(f: Arc<File>, pin: Option<&str>) -> Result<Arc<Self>> {
        let size = f.metadata().map_err(from_io)?.len();
        require((64..=i64::MAX as u64).contains(&size))?;
        let mut foot = [0; 64];
        f.read_exact_at(&mut foot, size - 64).map_err(from_io)?;
        let g = num(&foot[8..16]);
        let start = num(&foot[16..24]);
        let n = num(&foot[24..32]);
        let root = sha256::hex(&foot[32..]);
        require(
            &foot[..8] == b"DOSTF001"
                && g > 0
                && n <= CAP as u64
                && start.checked_add(n) == Some(size - 64)
                && pin.is_none_or(|x| x == root),
        )?;
        let mut inv = vec![0; n as usize];
        f.read_exact_at(&mut inv, start).map_err(from_io)?;
        require(inv.last() == Some(&10) && digest(&inv) == root)?;
        let mut lines = std::str::from_utf8(&inv).map_err(|_| bad())?.split_terminator('\n');
        let first = lines.next().ok_or_else(bad)?;
        let block_size = if first.contains("\"formats\":[\"AUTH16K1\"") {
            16384
        } else {
            BLOCK
        };
        let id = field(first, "store_id")?.to_owned();
        require(
            !id.is_empty() && id.len() <= 128 && id.bytes().all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x)),
        )?;
        let hash = field(first, "chain")?;
        require(valid_hash(hash))?;
        let mut head = Snapshot {
            count: integer(first, "count")?,
            chain: [0; 32],
        };
        for (i, b) in head.chain.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
        }
        let mut rows = BTreeMap::<String, Row>::new();
        let mut base = 0;
        let mut sum = 0;
        let mut end = None;
        let mut pages = 0;
        for l in lines {
            require(l.len() < 65536 && rows.len() < 65536)?;
            let (name, r) = parse_row(l, g)?;
            require(base == r.base && rows.last_key_value().is_none_or(|(k, _)| *k < name))?;
            if name.starts_with("zz-auth/") {
                end.get_or_insert(base);
                require(name == auth(pages) && r.len == PAGE)?;
                pages += 1;
            }
            base = step(base, r.len)?;
            require(base <= start)?;
            sum += r.len;
            rows.insert(name, r);
        }
        let end = end.ok_or_else(bad)?;
        require(
            end > 0
                && pages == end.div_ceil(block_size * 128)
                && base == start
                && first
                    == header(g, &id, &head, rows.len(), sum).replace(
                        "\"formats\":[\"AUTH64K1\"",
                        if block_size == BLOCK {
                            "\"formats\":[\"AUTH64K1\""
                        } else {
                            "\"formats\":[\"AUTH16K1\""
                        },
                    ),
        )?;
        Ok(Arc::new(Self {
            file: f,
            rows,
            end,
            head,
            root,
            generation: g,
            id,
            windows: (0..8).map(|_| Mutex::new(None)).collect(),
            counts: Default::default(),
            inventory_bytes: n + 64,
            cache_windows: true,
            width: 16,
            block_size,
            by_class: Default::default(),
            ns: Default::default(),
            timing: false,
            cache: (0..(4194304 / block_size)).map(|_| Mutex::new(None)).collect(),
        }))
    }
    pub fn names(&self) -> BTreeSet<String> {
        self.rows
            .keys()
            .filter(|k| !k.starts_with("zz-auth/"))
            .cloned()
            .collect()
    }
    pub fn input(self: &Arc<Self>, name: &str) -> Result<Input> {
        let r = self.rows.get(name).ok_or_else(bad)?;
        require(r.base < self.end)?;
        Ok(Input::Virtual(Arc::new(Slice(
            self.clone(),
            r.clone(),
            if name.contains("bitmap-") || name.ends_with("live_flat.bits") {
                4
            } else if name.starts_with("live/forward/") || name == "journal/positions.bin" {
                5
            } else if name.starts_with("journal/segments/seg-") {
                6
            } else {
                0
            },
        ))))
    }
    #[cfg(target_os = "linux")]
    pub fn random(&self) -> Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: self owns the descriptor for the duration of the advice.
        let e = unsafe { libc::posix_fadvise(self.file.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM) };
        if e != 0 {
            return Err(from_io(io::Error::from_raw_os_error(e)));
        }
        Ok(())
    }
    pub fn stats(&self) -> [u64; 5] {
        let [hit, miss, reads, bytes] = self.counts.each_ref().map(|n| n.load(Relaxed));
        [hit, miss, reads, bytes, self.inventory_bytes]
    }
    pub fn configure(&mut self, width: u64) -> Result<()> {
        require(matches!(width, 0 | 1 | 16))?;
        self.cache_windows = width > 0;
        self.width = width.max(1);
        self.windows = (0..128 / self.width).map(|_| Mutex::new(None)).collect();
        Ok(())
    }
    fn page(&self, index: u64) -> io::Result<Arc<[u8]>> {
        let width = self.width;
        let start = index / width * width;
        let mut slot = self.windows[(start / width % self.windows.len() as u64) as usize]
            .lock()
            .unwrap();
        if let Some((n, bytes)) = slot.as_ref() {
            if *n == start && self.cache_windows {
                return Ok(bytes.clone());
            }
        }
        let count = width.min(self.end.div_ceil(self.block_size * 128) - start);
        let mut buf = vec![0; (PAGE * count) as usize];
        self.file.read_exact_at(&mut buf, self.end + start * PAGE)?;
        self.counts[2].fetch_add(1, Relaxed);
        self.counts[3].fetch_add(buf.len() as u64, Relaxed);
        for (i, page) in buf.chunks_exact(PAGE as usize).enumerate() {
            if digest(page) != self.rows[&auth(start + i as u64)].hash {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        let page: Arc<[u8]> = buf.into();
        if self.cache_windows {
            *slot = Some((start, page.clone()))
        }
        Ok(page)
    }
    fn block(&self, i: u64, class: usize) -> io::Result<Arc<[u8]>> {
        let mut slot = self.cache[(i % self.cache.len() as u64) as usize].lock().unwrap();
        if let Some((j, b)) = slot.as_ref() {
            if i == *j {
                self.counts[0].fetch_add(1, Relaxed);
                return Ok(b.clone());
            }
        }
        self.by_class[class * 2].fetch_add(1, Relaxed);
        self.counts[1].fetch_add(1, Relaxed);
        let page = self.page(i / 128)?;
        let offset = if self.cache_windows {
            (i / 128 % self.width) * PAGE
        } else {
            0
        };
        let at = i * self.block_size;
        let mut b = vec![0; self.block_size.min(self.end - at) as usize];
        self.file.read_exact_at(&mut b, at)?;
        let p = offset as usize + (i % 128) as usize * 32;
        if hash_bytes(&b) != page[p..p + 32] {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let bytes: Arc<[u8]> = b.into();
        *slot = Some((i, bytes.clone()));
        Ok(bytes)
    }
    pub fn scrub(&self) -> Result<()> {
        Self::load(self.file.clone(), Some(&self.root))?;
        let mut b = vec![0; 65536];
        let mut i = 0;
        for r in self.rows.values() {
            let mut h = sha256::Hasher::accelerated();
            let mut at = r.base;
            let stop = at + r.len;
            while at < stop {
                let s = &mut b[..(stop - at).min(BLOCK) as usize];
                self.file.read_exact_at(s, at).map_err(from_io)?;
                h.write(s);
                at += s.len() as u64;
            }
            require(sha256::hex(&h.sum()) == r.hash)?;
            let pad = &mut b[..(step(r.base, r.len)? - stop) as usize];
            self.file.read_exact_at(pad, stop).map_err(from_io)?;
            require(pad.iter().all(|&x| x == 0))?;
            if r.base >= self.end {
                require(digest(&hash_page(&self.file, self.end, i, self.block_size)?) == r.hash)?;
                i += 1;
            }
        }
        Ok(())
    }
}
struct Slice(Arc<Archive>, Row, usize);
impl ExtentReader for Slice {
    fn byte_len(&self) -> io::Result<u64> {
        Ok(self.1.len)
    }
    fn read_exact_at(&self, mut buf: &mut [u8], off: u64) -> io::Result<()> {
        let start = self.0.timing.then(std::time::Instant::now);
        let class = if self.2 != 0 { self.2 } else { IO_CLASS.get() };
        self.0.by_class[class * 2 + 1].fetch_add(buf.len() as u64, Relaxed);
        if off > self.1.len || buf.len() as u64 > self.1.len - off {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut pos = self.1.base + off;
        while !buf.is_empty() {
            let b = self.0.block(pos / self.0.block_size, class)?;
            let a = (pos % self.0.block_size) as usize;
            let n = buf.len().min(b.len() - a);
            buf[..n].copy_from_slice(&b[a..a + n]);
            buf = &mut buf[n..];
            pos += n as u64;
        }
        if let Some(t) = start {
            self.0.ns[class].fetch_add(t.elapsed().as_nanos() as u64, Relaxed);
        }
        Ok(())
    }
}
#[test]
fn strict_inventory_fields() {
    let r = Row {
        base: 0,
        len: 12,
        hash: "a".repeat(64),
    };
    let l = row("live/DELTA", &r, 7);
    assert!(parse_row(&l, 7).is_ok());
    for x in [
        l.replace("\"12\"", "\"012\""),
        l.replace("{", "{\"base\":\"0\","),
        l.replace("live/", "../"),
    ] {
        assert!(parse_row(&x, 7).is_err())
    }
}
#[test]
fn authenticated_reads_pin_bytes_and_scrub_rechecks_disk() -> Result<()> {
    let p = std::env::temp_dir().join(format!("dostf001-{}-auth", std::process::id()));
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&p)
        .map_err(from_io)?;
    fs::remove_file(p).map_err(from_io)?;
    let original = f.try_clone().map_err(from_io)?;
    let root = pack(
        f,
        1,
        "test",
        &Snapshot::default(),
        BTreeMap::from([("history/test".into(), Part::Bytes(vec![19; 131073]))]),
    )?;
    let f = Arc::new(original);
    assert!(Archive::load(f.clone(), Some("wrong")).is_err());
    let a = Archive::load(f.clone(), Some(&root))?;
    a.scrub()?;
    let input = a.input("history/test")?;
    let mut b = [0; 2];
    input.read_exact_at(&mut b, 65535).map_err(from_io)?;
    assert_eq!(b, [19, 19]);
    assert!(input.read_exact_at(&mut b, 131072).is_err());
    assert!(input.read_exact_at(&mut b, u64::MAX).is_err());
    f.write_all_at(&[81], 65535).map_err(from_io)?;
    input.read_exact_at(&mut b, 65535).map_err(from_io)?;
    assert_eq!(b, [19, 19]);
    assert!(a.scrub().is_err());
    let reopen = || {
        Archive::load(f.clone(), Some(&root))
            .unwrap()
            .input("history/test")
            .unwrap()
    };
    assert!(reopen().read_exact_at(&mut b, 65535).is_err());
    f.write_all_at(&[19], 65535).map_err(from_io)?;
    f.write_all_at(&[1], 131073).map_err(from_io)?;
    assert!(a.scrub().is_err());
    f.write_all_at(&[0], 131073).map_err(from_io)?;
    f.write_all_at(&[1], a.end + 4095).map_err(from_io)?;
    assert!(reopen().read_exact_at(&mut b, 0).is_err());
    f.write_all_at(&[0], a.end + 4095).map_err(from_io)?;
    a.scrub()?;
    f.set_len(f.metadata().map_err(from_io)?.len() - 1).map_err(from_io)?;
    assert!(a.scrub().is_err());
    Ok(())
}
