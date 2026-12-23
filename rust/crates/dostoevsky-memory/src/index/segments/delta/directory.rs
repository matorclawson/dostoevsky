//! Group existing footer bytes without changing the durable encoding.
//! Charge resident guides across cuts. Excess directories use private scratch.
use super::store::*;
use super::*;
use dostoevsky_format::crc32c::checksum;
#[allow(unused_imports)] // carried v42.28 code, kept as delivered
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicUsize, Ordering};
type Leaf = (Vec<u8>, u64, usize, u32);
const WIDTH: usize = 32;
static USED: AtomicUsize = AtomicUsize::new(0);
const CAP: usize = 8 << 20;
struct Guide {
    first: Box<[u8]>,
    data: u64,
    meta: u64,
    len: u32,
    crc: u32,
}
// For adjacent byte strings a strict interior separator need not exist.
// The shortest useful fence obeys previous < fence <= first.
pub(super) fn separator(previous: &[u8], first: &[u8]) -> Vec<u8> {
    if previous.is_empty() {
        return first.to_vec();
    }
    let n = previous.iter().zip(first).take_while(|(x, y)| x == y).count();
    first[..(n + 1).min(first.len())].to_vec()
}
struct Flat {
    bytes: Vec<u8>,
    positions: Vec<[u8; 12]>,
}
impl Flat {
    fn row(&self, i: usize) -> Result<(&[u8], u64, usize, u32)> {
        let loc = &self.positions[i];
        let p = u32::from_le_bytes(loc[..4].try_into().unwrap()) as usize;
        let (k, len, crc) = entry(&mut Cursor::new(&self.bytes[p..]))?;
        Ok((k, number(&loc[4..])?, len, crc))
    }
}
pub(super) struct Directory {
    flat: Option<Flat>,
    guides: Vec<Guide>,
    spill: Option<PageFile>,
    charge: usize,
    count: usize,
    cache: Arc<Mutex<Cache>>,
}
impl Drop for Directory {
    fn drop(&mut self) {
        USED.fetch_sub(self.charge, Ordering::Relaxed);
    }
}
fn entry<'a>(c: &mut Cursor<'a>) -> Result<(&'a [u8], usize, u32)> {
    let n = c.u32().ok_or_else(bad)?;
    let k = c.take(n as usize).ok_or_else(bad)?;
    let len = c.u32().ok_or_else(bad)? as usize;
    if len == 0 || len > MAX_ROW + 5 {
        return Err(bad());
    }
    Ok((k, len, c.u32().ok_or_else(bad)?))
}
impl Directory {
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.count
    }
    fn append_guide(&mut self, root: &Path, g: Guide, cap: usize) -> Result<()> {
        fn spill(f: &mut PageFile, g: &Guide) -> Result<()> {
            let mut b = Vec::with_capacity(28);
            write_u64(&mut b, g.data);
            write_u64(&mut b, g.meta);
            write_u32(&mut b, g.len);
            write_u32(&mut b, g.crc);
            let sum = checksum(&b);
            write_u32(&mut b, sum);
            f.write_all(&b).map_err(from_io)
        }
        if let Some(f) = &mut self.spill {
            return spill(f, &g);
        }
        let extra = if self.guides.len() == self.guides.capacity() {
            self.guides.len().max(1)
        } else {
            0
        };
        let bytes = g.first.len() + extra * size_of::<Guide>();
        if USED
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n + bytes <= cap.min(CAP)).then_some(n + bytes)
            })
            .is_ok()
        {
            self.charge += bytes;
            self.guides.reserve_exact(extra);
            self.guides.push(g);
        } else {
            if root.starts_with("/@dostf001") {
                return Err(limit());
            }
            let mut f = backlog::scratch(root)?;
            for old in &self.guides {
                spill(&mut f, old)?
            }
            spill(&mut f, &g)?;
            self.guides = vec![];
            USED.fetch_sub(std::mem::take(&mut self.charge), Ordering::Relaxed);
            self.spill = Some(f);
        }
        Ok(())
    }

    // Optional, authenticated secondary directory for immutable snapshots.
    // One fence per 32 leaves. Strict scrub rebuilds it from native bytes.
    pub(super) fn open(
        root: &Path,
        src: &Source<'_>,
        path: &Path,
        file: &Arc<Input>,
        desc: (u64, u64, u32),
        cache: Arc<Mutex<Cache>>,
    ) -> Result<Self> {
        let (start, len, crc) = desc;
        let name = path.with_extension("guide");
        // An optional rebuildable accelerator for trusted, immutable native KV files.
        // A read-only client never creates a sidecar. Packed snapshots keep their own rules.
        let local = src.resolve.is_none()
            && src.collect.is_none()
            && !src.guided
            && path.extension().is_some_and(|x| x == "kv")
            && len >= 65536
            && enabled("DOST_NATIVE_GUIDES");
        let side = path.with_extension("native-guide");
        let bytes = if local && side.try_exists().map_err(from_io)? {
            Some(src.bytes(&side, CAP as u64)?)
        } else if src.guided {
            Some(src.bytes(&name, CAP as u64)?)
        } else {
            None
        };
        if let Some(b) = bytes.as_ref().filter(|_| src.defer || local) {
            let mut c = Cursor::new(disk::check(b)?);
            if c.take(8) != Some(b"DFENCE01") || c.u64() != Some(start) || c.u64() != Some(len) || c.u32() != Some(crc)
            {
                return Err(bad());
            }
            let count = c.u32().ok_or_else(bad)? as usize;
            let mut out = Self {
                flat: None,
                guides: vec![],
                spill: None,
                charge: 0,
                count,
                cache,
            };
            let mut next = start;
            for i in 0..count.div_ceil(WIDTH) {
                let n = c.u32().ok_or_else(bad)? as usize;
                let first = c.take(n).ok_or_else(bad)?;
                let data = c.u64().ok_or_else(bad)?;
                let size = c.u32().ok_or_else(bad)?;
                let sum = c.u32().ok_or_else(bad)?;
                let rows = WIDTH.min(count - i * WIDTH);
                if n > MAX_ROW
                    || size as usize > CAP
                    || (size as usize) < rows * 12
                    || data >= start
                    || (i == 0 && data != 0)
                    || out
                        .guides
                        .last()
                        .is_some_and(|g| g.first.as_ref() >= first || g.data >= data)
                {
                    return Err(bad());
                }
                out.append_guide(
                    root,
                    Guide {
                        first: first.into(),
                        data,
                        meta: next,
                        len: size,
                        crc: sum,
                    },
                    CAP,
                )?;
                next = next.checked_add(size as u64).ok_or_else(bad)?;
            }
            if !c.finished() || next != start + len || (count == 0 && start != 0) {
                return Err(bad());
            }
            return Ok(out);
        }
        let grouped = src.guided || src.collect.is_some();
        let out = Self::stream(
            if grouped { Path::new("/@dostf001") } else { root },
            file.cursor(start).map_err(from_io)?,
            &mut std::io::sink(),
            desc,
            cache,
            CAP,
        )?;
        if grouped || (local && !src.defer && out.spill.is_none() && out.flat.is_none()) {
            let mut b = b"DFENCE01".to_vec();
            write_u64(&mut b, start);
            write_u64(&mut b, len);
            write_u32(&mut b, crc);
            write_u32(&mut b, u32::try_from(out.count).map_err(|_| limit())?);
            for g in &out.guides {
                write_u32(&mut b, g.first.len() as u32);
                b.extend_from_slice(&g.first);
                write_u64(&mut b, g.data);
                write_u32(&mut b, g.len);
                write_u32(&mut b, g.crc);
            }
            disk::finish(&mut b);
            if b.len() > CAP || bytes.is_some_and(|v| v != b) {
                return Err(bad());
            }
            if local {
                disk::publish(root, &side, |file| file.write_all(&b))?;
            }
            if let Some(map) = src.collect {
                map.borrow_mut().insert(name, b);
            }
        }
        Ok(out)
    }

    // Reconstruct guides while consuming one framed key at a time. During
    // publication the same stream also copies the staged footer to the run.
    pub(super) fn stream(
        root: &Path,
        source: impl Read,
        sink: &mut impl Write,
        (start, len, expected): (u64, u64, u32),
        cache: Arc<Mutex<Cache>>,
        cap: usize,
    ) -> Result<Self> {
        use dostoevsky_format::crc32c::update;
        let mut input = std::io::BufReader::with_capacity(65536, source.take(len));
        let mut out = Self {
            flat: None,
            guides: vec![],
            spill: None,
            charge: 0,
            count: 0,
            cache,
        };
        let allow = root.ends_with("key-levels") && len > 0 && len <= CAP as u64 / 2;
        #[cfg(test)]
        let allow = allow && std::env::var_os("PIPE_GROUPED").is_none();
        if allow {
            let size = 2 * len as usize;
            if USED
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |x| {
                    (x + size <= cap.min(CAP)).then_some(x + size)
                })
                .is_ok()
            {
                out.charge = size;
                out.flat = Some(Flat {
                    bytes: Vec::with_capacity(len as usize),
                    positions: Vec::with_capacity(len as usize / 12),
                });
            }
        }
        let (mut pos, mut at, mut crc) = (0u64, 0u64, 0u32);
        let mut prev = Vec::new();
        let mut row = Vec::new();
        while pos < len {
            let mut g = Guide {
                first: Box::default(),
                data: at,
                meta: start.checked_add(pos).ok_or_else(bad)?,
                len: 0,
                crc: 0,
            };
            for j in 0..WIDTH {
                if pos == len {
                    break;
                }
                let mut n = [0; 4];
                input.read_exact(&mut n).map_err(from_io)?;
                let size = u32::from_le_bytes(n) as usize;
                if size > MAX_ROW || size as u64 + 12 > len - pos {
                    return Err(bad());
                }
                row.resize(size + 12, 0);
                row[..4].copy_from_slice(&n);
                input.read_exact(&mut row[4..]).map_err(from_io)?;
                let (key, leaf_len, _) = entry(&mut Cursor::new(&row))?;
                if out.count > 0 && prev.as_slice() >= key {
                    return Err(bad());
                }
                if let Some(f) = &mut out.flat {
                    let mut p = [0; 12];
                    p[..4].copy_from_slice(&(pos as u32).to_le_bytes());
                    p[4..].copy_from_slice(&at.to_le_bytes());
                    f.positions.push(p);
                    f.bytes.extend(&row);
                } else if j == 0 {
                    g.first = key.into()
                }
                prev.clear();
                prev.extend_from_slice(key);
                at = at.checked_add(leaf_len as u64).ok_or_else(bad)?;
                pos += row.len() as u64;
                g.len += row.len() as u32;
                g.crc = update(g.crc, &row);
                crc = update(crc, &row);
                sink.write_all(&row).map_err(from_io)?;
                out.count += 1;
            }
            if out.flat.is_none() {
                out.append_guide(root, g, cap)?
            }
        }
        if at != start || crc != expected {
            return Err(bad());
        }
        if let Some(f) = &mut out.flat {
            f.positions.shrink_to_fit();
            let used = f.bytes.capacity() + 12 * f.positions.capacity();
            USED.fetch_sub(out.charge - used, Ordering::Relaxed);
            out.charge = used;
        }
        Ok(out)
    }
    fn group(&self, file: &Arc<Input>, g: usize) -> Result<(u64, Arc<Vec<u8>>)> {
        io_class!(1);
        let (data, meta, len, crc) = if let Some(f) = &self.spill {
            #[cfg(test)]
            pipeline::measure(|d| d.guide_spill_reads += 1);
            let mut b = [0; 28];
            f.read_exact_at(&mut b, g as u64 * 28).map_err(from_io)?;
            if checksum(&b[..24]).to_le_bytes() != b[24..] {
                return Err(bad());
            }
            let mut c = Cursor::new(&b);
            (c.u64().unwrap(), c.u64().unwrap(), c.u32().unwrap(), c.u32().unwrap())
        } else {
            let a = &self.guides[g];
            (a.data, a.meta, a.len, a.crc)
        };
        let idx = usize::MAX - g;
        let set = (idx ^ ((Arc::as_ptr(file) as usize) >> 5)) % 256;
        if let Some(b) = self.cache.lock().unwrap().0[set].get(file, idx) {
            return Ok((data, b));
        }
        #[cfg(test)]
        let start = Instant::now();
        let mut b = vec![0; len as usize];
        file.read_exact_at(&mut b, meta).map_err(from_io)?;
        if checksum(&b) != crc {
            return Err(bad());
        }
        #[cfg(test)]
        pipeline::measure(|d| {
            d.guide_group_loads += 1;
            d.guide_pread_crc_ns += start.elapsed().as_nanos() as u64;
        });
        let b = Arc::new(b);
        if b.len() <= 4096 {
            self.cache.lock().unwrap().0[set].put(file, idx, b.clone())
        }
        Ok((data, b))
    }
    pub(super) fn locate(&self, file: &Arc<Input>, key: &[u8]) -> Result<usize> {
        if self.count == 0 || key.is_empty() {
            return Ok(0);
        }
        if let Some(f) = &self.flat {
            let (mut lo, mut hi) = (0, self.count);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if f.row(mid)?.0 <= key {
                    lo = mid + 1
                } else {
                    hi = mid
                }
            }
            return Ok(lo.saturating_sub(1));
        }
        let mut lo = 0;
        let mut hi = self.count.div_ceil(WIDTH);
        while lo < hi {
            let m = (hi + lo) / 2;
            let le = if self.spill.is_some() {
                let (_, b) = self.group(file, m)?;
                entry(&mut Cursor::new(&b))?.0 <= key
            } else {
                self.guides[m].first.as_ref() <= key
            };
            if le {
                lo = m + 1
            } else {
                hi = m
            }
        }
        let g = lo.saturating_sub(1);
        let (_, b) = self.group(file, g)?;
        let mut c = Cursor::new(&b);
        let mut i = g * WIDTH;
        while !c.finished() && entry(&mut c)?.0 <= key {
            i += 1
        }
        Ok(i.saturating_sub(1))
    }
    pub(super) fn get(&self, file: &Arc<Input>, i: usize) -> Result<Option<Leaf>> {
        if i >= self.count {
            return Ok(None);
        }
        if let Some(f) = &self.flat {
            let (k, at, len, crc) = f.row(i)?;
            return Ok(Some((k.to_vec(), at, len, crc)));
        }
        let (mut at, b) = self.group(file, i / WIDTH)?;
        let mut c = Cursor::new(&b);
        for _ in 0..i % WIDTH {
            at = at.checked_add(entry(&mut c)?.1 as u64).ok_or_else(bad)?
        }
        let (k, len, crc) = entry(&mut c)?;
        Ok(Some((k.to_vec(), at, len, crc)))
    }
}
#[cfg(test)]
#[test]
fn delta_spilled_guides_check_boundaries_and_crc() -> Result<()> {
    let root = std::env::temp_dir();
    let mut bytes = vec![];
    for i in 0..101u32 {
        write_u32(&mut bytes, 4);
        bytes.extend_from_slice(&i.to_be_bytes());
        write_u32(&mut bytes, 1);
        write_u32(&mut bytes, 0);
    }
    let mut f = backlog::scratch(&root)?;
    f.write_all(&[0; 101])
        .and_then(|_| f.write_all(&bytes))
        .map_err(from_io)?;
    #[cfg(feature = "experimental-v42")]
    let f = f.raw;
    let file = Arc::new(Input::Native(f));
    let d = Directory::stream(
        &root,
        bytes.as_slice(),
        &mut std::io::sink(),
        (101, bytes.len() as u64, checksum(&bytes)),
        Arc::default(),
        0,
    )?;
    assert!(d.spill.is_some());
    for i in 0..101u32 {
        assert_eq!(d.locate(&file, &i.to_be_bytes())?, i as usize);
        assert_eq!(d.get(&file, i as usize)?.unwrap().1, i as u64);
    }
    // Forced zero-budget fallback and resident routing must agree on
    // boundary keys, interior misses and the last partial group.
    let levels = root.join("key-levels");
    let flat = Directory::stream(
        &levels,
        bytes.as_slice(),
        &mut std::io::sink(),
        (101, bytes.len() as u64, checksum(&bytes)),
        Arc::default(),
        CAP,
    )?;
    for i in 0..105u32 {
        let mut k = i.to_be_bytes().to_vec();
        k.push(0xff);
        assert_eq!(d.locate(&file, &k)?, flat.locate(&file, &k)?);
        assert_eq!(d.get(&file, i as usize)?, flat.get(&file, i as usize)?);
    }
    let Input::Native(raw) = &*file else { unreachable!() };
    raw.write_all_at(&[255], 101).map_err(from_io)?;
    let cold = Directory::stream(
        &root,
        bytes.as_slice(),
        &mut std::io::sink(),
        (101, bytes.len() as u64, checksum(&bytes)),
        Arc::default(),
        0,
    )?;
    assert!(cold.get(&file, 1).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn delta_stream_footer_bounds() -> Result<()> {
    use dostoevsky_format::crc32c::update;
    let root = std::env::temp_dir();
    let big = std::env::var_os("DELTA_FOOTER").is_some();
    let count = if big { 1_290_000u64 } else { 4099 };
    let mut w = std::io::BufWriter::with_capacity(16384, backlog::scratch(&root)?);
    let mut crc = 0;
    let mut row = [0u8; 64];
    row[..4].copy_from_slice(&52u32.to_le_bytes());
    row[56..60].copy_from_slice(&4096u32.to_le_bytes());
    for i in 0..count {
        row[4..12].copy_from_slice(&i.to_be_bytes());
        w.write_all(&row).map_err(from_io)?;
        crc = update(crc, &row);
    }
    let mut input = w.into_inner().map_err(|e| from_io(e.into_error()))?;
    input.rewind().map_err(from_io)?;
    let mut output = backlog::scratch(&root)?;
    let desc = (count * 4096, count * 64, crc);
    let t = Instant::now();
    let built = Directory::stream(&root, &input, &mut output, desc, Arc::default(), CAP)?;
    let copy = t.elapsed();
    assert_eq!(logical(&output).map_err(from_io)?, count * 64);
    assert_eq!(built.count, count as usize);
    let charge = built.charge;
    drop(built);
    output.rewind().map_err(from_io)?;
    let t = Instant::now();
    let reopened = Directory::stream(&root, &output, &mut std::io::sink(), desc, Arc::default(), CAP)?;
    assert_eq!(reopened.count, count as usize);
    if big {
        eprintln!(
            "footer entries={count} bytes={} guide_charge={charge} copy_verify={copy:?} reopen_verify={:?}",
            count * 64,
            t.elapsed()
        );
    }
    if !big {
        output.write_all_at(&[0xff], count * 64 - 1).map_err(from_io)?;
        output.rewind().map_err(from_io)?;
        assert!(Directory::stream(&root, &output, &mut std::io::sink(), desc, Arc::default(), CAP).is_err());
        output.set_len(count * 64 - 1).map_err(from_io)?;
        output.rewind().map_err(from_io)?;
        assert!(Directory::stream(&root, &output, &mut std::io::sink(), desc, Arc::default(), CAP).is_err());
    }
    Ok(())
}
#[cfg(test)]
pub(super) fn used() -> usize {
    USED.load(Ordering::Relaxed)
}

#[test]
fn compact_separator_handles_adjacent_byte_keys() {
    for (a, b, want) in [
        (b"k".as_slice(), b"k\0".as_slice(), b"k\0".as_slice()),
        (b"key100", b"key200", b"key2"),
        (b"k\xff", b"l\0", b"l"),
    ] {
        let s = separator(a, b);
        assert_eq!(s, want);
        assert!(a < s.as_slice() && s.as_slice() <= b);
    }
}
