//! Immutable forward segments. The snapshot owns both the range directory
//! and a Roaring-style map of 16-bit containers. No wire compatibility implied.
use super::*;
mod managed;
mod vertical;
use dostoevsky_format::crc32c::checksum;
#[allow(unused_imports)] // carried v42.28 code, kept as delivered
use std::os::unix::fs::FileExt;

#[derive(Clone)]
enum Container {
    Array(Vec<u16>),
    Bits(Box<[u64; 1024]>),
}
impl Container {
    fn has(&self, i: u16) -> bool {
        match self {
            Self::Array(a) => a.binary_search(&i).is_ok(),
            Self::Bits(a) => a[i as usize / 64] & (1 << (i % 64)) != 0,
        }
    }
    fn set(&mut self, i: u16, on: bool) {
        if let Self::Array(a) = self {
            match (a.binary_search(&i), on) {
                (Ok(j), false) => {
                    a.remove(j);
                }
                (Err(j), true) => a.insert(j, i),
                _ => return,
            }
            if a.len() > 4096 {
                let mut b = Box::new([0; 1024]);
                for &x in a.iter() {
                    b[x as usize / 64] |= 1 << (x % 64)
                }
                *self = Self::Bits(b);
            }
        } else if let Self::Bits(a) = self {
            let w = &mut a[i as usize / 64];
            let mask = 1 << (i % 64);
            if on {
                *w |= mask
            } else {
                *w &= !mask
            }
        }
    }
}
#[derive(Clone, Copy)]
struct Anchor {
    first: u64,
    at: u64,
    len: u32,
    crc: u32,
}
impl Anchor {
    fn encode(self, b: &mut Vec<u8>) {
        write_u64(b, self.first);
        write_u64(b, self.at);
        write_u32(b, self.len);
        write_u32(b, self.crc)
    }
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(Self {
            first: c.u64().ok_or_else(bad)?,
            at: c.u64().ok_or_else(bad)?,
            len: c.u32().ok_or_else(bad)?,
            crc: c.u32().ok_or_else(bad)?,
        })
    }
}
struct Segment {
    id: u64,
    file: managed::Handle,
    last: u64,
    rows: u64,
    groups: Vec<Anchor>,
    hot: Option<Box<[Anchor]>>,
}
const GROUP: usize = 128;
const HOT: usize = (6 << 20) / size_of::<Anchor>();
#[derive(Default)]
pub(super) struct Frame {
    tag: Option<(u64, u64)>,
    bytes: Vec<u8>,
}
impl Segment {
    fn find(&self, off: u64) -> Result<Anchor> {
        if let Some(a) = &self.hot {
            return Ok(a[a.partition_point(|x| x.first <= off) - 1]);
        }
        let g = self.groups[self.groups.partition_point(|a| a.first <= off) - 1];
        let mut buf = [0; 24 * GROUP];
        let b = &mut buf[..g.len as usize];
        self.file.read_exact_at(b, g.at).map_err(from_io)?;
        if checksum(b) != g.crc {
            return Err(bad());
        }
        let mut c = Cursor::new(b);
        let mut a = Anchor::parse(&mut c)?;
        if a.first != g.first {
            return Err(bad());
        }
        while !c.finished() {
            let x = Anchor::parse(&mut c)?;
            if x.first > off {
                break;
            }
            a = x
        }
        if a.len as usize > MAX_ROW + 16 || a.len < 13 {
            return Err(bad());
        }
        Ok(a)
    }
}
#[derive(Default, Clone)]
pub(super) struct Forward {
    pub(super) hinted: bool,
    pub(super) managed: bool,
    pub(super) vertical: bool,
    pub(super) accounted: bool,
    live_bytes: BTreeMap<u64, u64>,
    chain: std::sync::OnceLock<managed::Chain>,
    segments: Vec<Arc<Segment>>,
    used: usize,
    bits: BTreeMap<u64, Arc<Container>>,
    flat_file: Option<(Arc<Input>, u64)>,
}
fn path(root: &Path, id: u64) -> PathBuf {
    root.join(format!("forward-{id:016x}.bin"))
}
pub(super) fn meta(root: &Path, id: u64) -> PathBuf {
    root.join(format!("forward-{id:016x}.map"))
}
impl Forward {
    pub(super) fn live(&self, off: u64) -> bool {
        self.bits.get(&(off >> 16)).is_some_and(|c| c.has(off as u16))
    }
    fn checked_live(&self, off: u64) -> Result<bool> {
        if let Some((file, count)) = &self.flat_file {
            if off >= *count {
                return Err(bad());
            }
            let mut b = [0u8; 1];
            file.read_exact_at(&mut b, off / 8).map_err(from_io)?;
            return Ok(b[0] & (1 << (off % 8)) != 0);
        }
        Ok(self.live(off))
    }
    pub(super) fn totals(&self) -> (u64, u64) {
        (
            self.segments.iter().map(|s| s.groups[0].at).sum(),
            self.live_bytes.values().sum(),
        )
    }
    pub(super) fn get(&self, off: u64) -> Result<Option<Vec<u8>>> {
        self.read(off, &mut Frame::default())
    }
    pub(super) fn read(&self, off: u64, frame: &mut Frame) -> Result<Option<Vec<u8>>> {
        self.read_mode(off, frame, false)
    }
    pub(super) fn read_mode(&self, off: u64, frame: &mut Frame, hot: bool) -> Result<Option<Vec<u8>>> {
        if !self.checked_live(off)? {
            return Ok(None);
        }
        let n = self.segments.partition_point(|s| s.groups[0].first <= off);
        let s = self.segments.get(n.wrapping_sub(1)).ok_or_else(bad)?;
        let a = s.find(off)?;
        if frame.tag != Some((s.id, a.at)) {
            frame.tag = None;
            frame.bytes.resize(a.len as usize, 0);
            s.file.read_exact_at(&mut frame.bytes, a.at).map_err(from_io)?;
            if checksum(&frame.bytes) != a.crc {
                return Err(bad());
            }
            frame.tag = Some((s.id, a.at));
            #[cfg(test)]
            super::pipeline::measure(|d| {
                d.forward_reads += 1;
                d.forward_bytes += a.len as u64;
            });
        }
        let mut c = Cursor::new(&frame.bytes);
        while !c.finished() {
            let x = c.u64().ok_or_else(bad)?;
            let len = c.u32().ok_or_else(bad)? as usize;
            let v = c.take(len).ok_or_else(bad)?;
            if self.hinted {
                // The checked group covers the inner checksum and all payload bytes.
                c.u32().ok_or_else(bad)?;
            }
            if x == off {
                return Ok(Some(if self.vertical {
                    vertical::unpack(s, off, v, hot)?
                } else {
                    v.to_vec()
                }));
            }
        }
        Err(bad())
    }
    pub(super) fn append(
        &mut self,
        root: &Path,
        id: u64,
        hints: &mut Vec<(u64, Hint)>,
        mut next: impl FnMut() -> Result<Option<(Vec<u8>, Vec<u8>)>>,
    ) -> Result<()> {
        let id = if self.managed {
            self.chain.take();
            managed::reserve(root)?
        } else {
            id
        };
        let mut last = 0;
        let mut rows = 0;
        let p = path(root, id);
        let mut anchors = Vec::new();
        let mut groups = Vec::new();
        let mut frame = vec![];
        let mut at = 0;
        let mut slots = 0;
        let mut first = 0;
        let mut cold = if self.vertical {
            Some(std::io::BufWriter::with_capacity(65536, backlog::scratch(root)?))
        } else {
            None
        };
        let mut cold_len = 0;
        let mut physical = 0u64;
        let mut prev = None;
        disk::publish(root, &p, |w| {
            let mut flush = |b: &mut Vec<u8>, first| -> std::io::Result<()> {
                if b.is_empty() {
                    return Ok(());
                }
                anchors.push(Anchor {
                    first,
                    at,
                    len: b.len() as u32,
                    crc: checksum(b),
                });
                w.write_all(b)?;
                at += b.len() as u64;
                b.clear();
                Ok(())
            };
            while let Some((k, v)) = next().map_err(|_| std::io::Error::other("invalid forward input"))? {
                let err = || std::io::Error::other("invalid forward row");
                if k.len() != 9 || k[0] != b'd' || v.len() > MAX_ROW {
                    return Err(err());
                }
                let off = u64::from_be_bytes(k[1..].try_into().unwrap());
                if prev.is_some_and(|x| off <= x) {
                    return Err(err());
                }
                prev = Some(off);
                if self.accounted && (v.len() == 4 || v.is_empty()) {
                    if self.live(off) {
                        let debit = if v.is_empty() {
                            self.get(off).map_err(|_| err())?.ok_or_else(err)?.len() as u64 + 16
                        } else {
                            u32::from_le_bytes(v[..].try_into().unwrap()) as u64
                        };
                        let index = self
                            .segments
                            .partition_point(|s| s.groups[0].first <= off)
                            .checked_sub(1)
                            .ok_or_else(err)?;
                        let seg = &self.segments[index];
                        if off > seg.last || debit <= 16 {
                            return Err(err());
                        }
                        let qty = self.live_bytes.get_mut(&seg.id).ok_or_else(err)?;
                        *qty = qty.checked_sub(debit).ok_or_else(err)?;
                        Arc::make_mut(self.bits.get_mut(&(off >> 16)).ok_or_else(err)?).set(off as u16, false);
                    }
                    continue;
                }
                let chunk = self
                    .bits
                    .entry(off >> 16)
                    .or_insert_with(|| Arc::new(Container::Array(vec![])));
                Arc::make_mut(chunk).set(off as u16, !v.is_empty());
                if v.is_empty() {
                    continue;
                }
                let v = if let Some(c) = &mut cold {
                    vertical::pack(&v, off, c, &mut cold_len).map_err(|_| err())?
                } else {
                    v
                };
                if slots == 16 || frame.len() + v.len() + 12 > 65536 {
                    flush(&mut frame, first)?;
                    slots = 0
                }
                if slots == 0 {
                    first = off
                }
                let start = frame.len();
                write_u64(&mut frame, off);
                write_u32(&mut frame, v.len() as u32);
                frame.extend(v);
                if self.hinted {
                    let crc = checksum(&frame[start..]);
                    write_u32(&mut frame, crc);
                    let n = frame.len() - start;
                    if id <= u32::MAX as u64 && physical <= u32::MAX as u64 && n < 65535 {
                        let mut h = [0; 10];
                        h[..4].copy_from_slice(&(id as u32).to_le_bytes());
                        h[4..8].copy_from_slice(&(physical as u32).to_le_bytes());
                        h[8..].copy_from_slice(&(n as u16).to_le_bytes());
                        hints.push((off, h))
                    }
                    physical += n as u64;
                }
                last = off;
                rows += 1;
                slots += 1;
            }
            flush(&mut frame, first)?;
            let mut buf = Vec::new();
            for chunk in anchors.chunks(GROUP) {
                buf.clear();
                for a in chunk {
                    a.encode(&mut buf)
                }
                groups.push(Anchor {
                    first: chunk[0].first,
                    at,
                    len: buf.len() as u32,
                    crc: checksum(&buf),
                });
                w.write_all(&buf)?;
                at += buf.len() as u64;
            }
            if let Some(c) = cold {
                use std::io::{Seek, SeekFrom};
                let mut file = c.into_inner().map_err(|e| e.into_error())?;
                file.seek(SeekFrom::Start(0))?;
                if std::io::copy(&mut file, w)? != u64::from(cold_len) {
                    return Err(std::io::Error::other("short metadata"));
                }
            }
            if self.managed {
                w.write_all(b"DFWD0014")?;
                w.write_all(&id.to_le_bytes())?
            }
            Ok(())
        })?;
        if anchors.is_empty() {
            fs::remove_file(p).map_err(from_io)?;
        } else {
            if self
                .segments
                .last()
                .is_some_and(|s| s.groups.last().unwrap().first >= anchors[0].first)
            {
                return Err(bad());
            }
            if self.accounted {
                self.live_bytes.insert(id, physical);
            }
            self.segments.push(Arc::new(Segment {
                id,
                file: managed::Handle::new(p, id, self.managed)?,
                last,
                rows,
                groups,
                hot: if self.used + anchors.len() <= HOT {
                    self.used += anchors.len();
                    Some(anchors.into_boxed_slice())
                } else {
                    None
                },
            }))
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn save(&self, root: &Path, serial: u64) -> Result<u32> {
        self.save_with(root, serial, None, 0, None).map(|v| v.0)
    }
    pub(super) fn save_with(
        &self,
        root: &Path,
        serial: u64,
        old: Option<&Self>,
        prev: u64,
        capture: Option<&mut Vec<u8>>,
    ) -> Result<(u32, Vec<u64>)> {
        let chain = if self.managed {
            Some(self.checkpoint(root, serial, old)?)
        } else {
            None
        };
        let mut sum = 0;
        let mut emit_map = |w: &mut dyn Write| -> std::io::Result<()> {
            let mut send = |b: &[u8]| {
                sum = dostoevsky_format::crc32c::update(sum, b);
                w.write_all(b)
            };
            let mut buf = vec![];
            send(&(self.segments.len() as u64).to_le_bytes())?;
            for s in &self.segments {
                send(&s.id.to_le_bytes())?;
                if self.managed {
                    send(&s.last.to_le_bytes())?;
                    send(&s.rows.to_le_bytes())?;
                    if self.accounted {
                        send(
                            &self
                                .live_bytes
                                .get(&s.id)
                                .ok_or_else(|| std::io::Error::other("missing live bytes"))?
                                .to_le_bytes(),
                        )?;
                    }
                }
                send(&(s.groups.len() as u64).to_le_bytes())?;
                for a in &s.groups {
                    buf.clear();
                    a.encode(&mut buf);
                    send(&buf)?
                }
            }
            if let Some(chain) = chain {
                for (id, n, sum) in chain {
                    send(&id.to_le_bytes())?;
                    send(&n.to_le_bytes())?;
                    send(&sum.to_le_bytes())?
                }
                return Ok(());
            }
            for (k, v) in &self.bits {
                buf.clear();
                write_u64(&mut buf, *k);
                match &**v {
                    Container::Array(a) => {
                        write_u32(&mut buf, a.len() as u32);
                        for i in a {
                            buf.extend(i.to_le_bytes())
                        }
                    }
                    Container::Bits(a) => {
                        write_u32(&mut buf, u32::MAX);
                        for i in a.iter() {
                            write_u64(&mut buf, *i)
                        }
                    }
                }
                send(&buf)?
            }
            Ok(())
        };
        let mut retire = vec![];
        if let Some(b) = capture {
            emit_map(b).map_err(from_io)?;
        } else if self.accounted {
            let mut b = vec![];
            emit_map(&mut b).map_err(from_io)?;
            retire = versions::publish(root, meta, serial, prev, &b)?;
        } else {
            disk::publish(root, &meta(root, serial), |w| emit_map(w))?;
        }
        Ok((sum, retire))
    }
    #[cfg(test)]
    pub(super) fn load(root: &Path, serial: u64, expected: u32) -> Result<Self> {
        Self::load_with(root, serial, expected, false)
    }
    #[cfg(test)]
    pub(super) fn load_with(root: &Path, serial: u64, expected: u32, managed: bool) -> Result<Self> {
        Self::load_layout(root, serial, expected, managed, false, false, None, &Source::default())
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn load_layout(
        root: &Path,
        serial: u64,
        expected: u32,
        managed: bool,
        vertical: bool,
        accounted: bool,
        image: Option<Vec<u8>>,
        files: &Source<'_>,
    ) -> Result<Self> {
        let mut out = Self {
            vertical,
            accounted,
            managed,
            hinted: managed,
            ..Default::default()
        };
        let source: Box<dyn Read + Send> = if let Some(data) = image {
            Box::new(std::io::Cursor::new(data))
        } else if accounted {
            Box::new(std::io::Cursor::new(versions::load(root, meta, serial)?))
        } else {
            Box::new(PageFile::open(meta(root, serial)).map_err(from_io)?)
        };
        let mut input = std::io::BufReader::new(source);
        let mut crc = 0;
        let mut buf = [0; 8192];
        let mut read = |n: usize, b: &mut [u8]| -> Result<()> {
            input.read_exact(&mut b[..n]).map_err(from_io)?;
            crc = dostoevsky_format::crc32c::update(crc, &b[..n]);
            Ok(())
        };
        read(8, &mut buf)?;
        let mut last = None;
        for _ in 0..number(&buf[..8])? {
            read(16, &mut buf)?;
            let id = number(&buf[..8])?;
            let n = number(&buf[8..16])?;
            let (end, rows, n) = if managed {
                read(16, &mut buf)?;
                let rows = number(&buf[..8])?;
                if accounted {
                    if out.live_bytes.insert(id, number(&buf[8..16])?).is_some() {
                        return Err(bad());
                    }
                    read(8, &mut buf)?;
                    (n, rows, number(&buf[..8])?)
                } else {
                    (n, rows, number(&buf[8..16])?)
                }
            } else {
                (0, 0, n)
            };
            if n == 0 || id == 0 || (!managed && id > serial) || (managed && rows == 0) {
                return Err(bad());
            }
            let file = managed::Handle::from_source(path(root, id), id, managed, files)?;
            let probe = file.metadata_probe().map_err(from_io)?;
            let reader = probe.as_ref().unwrap_or(&file);
            let mut groups = vec![];
            let mut at = None;
            let mut hot = vec![];
            let resident = !files.defer && n <= ((HOT - out.used) / GROUP) as u64;
            for _ in 0..n {
                read(24, &mut buf)?;
                let g = Anchor::parse(&mut Cursor::new(&buf[..24]))?;
                if at.is_some_and(|x| x != g.at)
                    || g.len == 0
                    || g.len as usize > 24 * GROUP
                    || g.len % 24 != 0
                    || last.is_some_and(|o| o >= g.first)
                {
                    return Err(bad());
                }
                last = Some(g.first);
                at = Some(g.at.checked_add(g.len as u64).ok_or_else(bad)?);
                if resident {
                    let bytes = &mut buf[..g.len as usize];
                    reader.read_exact_at(bytes, g.at).map_err(from_io)?;
                    if checksum(bytes) != g.crc {
                        return Err(bad());
                    }
                    let mut c = Cursor::new(bytes);
                    while !c.finished() {
                        let a = Anchor::parse(&mut c)?;
                        if a.len as usize > MAX_ROW + 16 || a.len < 13 {
                            return Err(bad());
                        }
                        hot.push(a)
                    }
                }
                groups.push(g);
            }
            if managed {
                if last.is_none_or(|k| k > end) {
                    return Err(bad());
                }
                last = Some(end);
                at = at.and_then(|n| n.checked_add(16));
            }
            let len = reader.byte_len().map_err(from_io)?;
            if if vertical {
                at.is_none_or(|a| a >= len)
            } else {
                at != Some(len)
            } {
                return Err(bad());
            }
            if accounted && out.live_bytes[&id] > groups[0].at {
                return Err(bad());
            }
            out.used += hot.len();
            out.segments.push(Arc::new(Segment {
                id,
                file,
                last: end,
                rows,
                groups,
                hot: resident.then(|| hot.into_boxed_slice()),
            }))
        }
        if managed {
            use std::io::BufRead;
            let mut chain = vec![];
            while !input.fill_buf().map_err(from_io)?.is_empty() {
                if chain.len() >= 33 {
                    return Err(bad());
                }
                input.read_exact(&mut buf[..20]).map_err(from_io)?;
                crc = dostoevsky_format::crc32c::update(crc, &buf[..20]);
                let id = number(&buf[..8])?;
                let len = number(&buf[8..16])?;
                let sum = u32::from_le_bytes(buf[16..20].try_into().unwrap());
                if id > serial || id == 0 || chain.last().is_some_and(|e: &(u64, u64, u32)| e.0 >= id) {
                    return Err(bad());
                }
                chain.push((id, len, sum));
            }
            if crc != expected || chain.is_empty() {
                return Err(bad());
            }
            if let Some(count) = files.flat_count {
                let f = files.open(root.join("live_flat.bits"))?;
                if f.byte_len().map_err(from_io)? != count.div_ceil(8) {
                    return Err(bad());
                }
                if files.defer {
                    // Preserve exact native closure and bounds, but defer the redundant bitmap chain to scrub.
                    for &(id, n, _) in &chain {
                        if files.open(managed::bitmap(root, id))?.byte_len().map_err(from_io)? != n {
                            return Err(bad());
                        }
                    }
                    out.flat_file = Some((Arc::new(f), count));
                } else {
                    out.restore(root, &chain, files)?;
                    let mut buf = [0; 8192];
                    let mut at = 0;
                    while at < count {
                        let n = out.fill_bytes(at, count, &mut buf);
                        let mut b = [0; 8192];
                        f.read_exact_at(&mut b[..n], at / 8).map_err(from_io)?;
                        if b[..n] != buf[..n] {
                            return Err(bad());
                        }
                        at += n as u64 * 8;
                    }
                }
            } else {
                out.restore(root, &chain, files)?;
            }
            out.chain.set(chain).map_err(|_| bad())?;
        } else {
            crc = out.read_base(input, crc)?
        }
        if crc != expected {
            return Err(bad());
        }
        Ok(out)
    }
    fn read_base(&mut self, mut input: std::io::BufReader<impl Read>, mut crc: u32) -> Result<u32> {
        let mut buf = [0; 8192];
        use std::io::BufRead;
        while !input.fill_buf().map_err(from_io)?.is_empty() {
            input.read_exact(&mut buf[..12]).map_err(from_io)?;
            crc = dostoevsky_format::crc32c::update(crc, &buf[..12]);
            let key = number(&buf[..8])?;
            let count = u32::from_le_bytes(buf[8..12].try_into().unwrap());
            let n = match count {
                u32::MAX => 8192,
                0..=4096 => count as usize * 2,
                _ => return Err(bad()),
            };
            input.read_exact(&mut buf[..n]).map_err(from_io)?;
            crc = dostoevsky_format::crc32c::update(crc, &buf[..n]);
            let value = if count == u32::MAX {
                let mut bits = Box::new([0; 1024]);
                for (w, b) in bits.iter_mut().zip(buf.chunks_exact(8)) {
                    *w = number(b)?
                }
                Container::Bits(bits)
            } else {
                let a: Vec<_> = buf[..n]
                    .chunks_exact(2)
                    .map(|p| u16::from_le_bytes(p.try_into().unwrap()))
                    .collect();
                if a.windows(2).any(|w| w[0] >= w[1]) {
                    return Err(bad());
                }
                Container::Array(a)
            };
            if self.bits.insert(key, Arc::new(value)).is_some() {
                return Err(bad());
            }
        }
        Ok(crc)
    }
}
#[cfg(test)]
impl Forward {
    pub(super) fn stats(&self, root: &Path, serial: u64) -> Result<(usize, u64, u64)> {
        let mut sum = 0;
        for s in &self.segments {
            sum += s.file.byte_len().map_err(from_io)?
        }
        Ok((
            self.segments.len(),
            sum,
            if root.join(format!("semantic-edit-{serial:016x}.bin")).exists() {
                fs::metadata(root.join(format!("semantic-edit-{serial:016x}.bin")))
                    .map_err(from_io)?
                    .len()
            } else {
                fs::metadata(meta(root, serial)).map_err(from_io)?.len()
            },
        ))
    }
}
#[test]
fn forward_cold_descriptor_crc_and_bitmap_copy() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("forward12");
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut f = Forward {
        used: HOT,
        ..Forward::default()
    };
    let mut rows = (0..5000u64).map(|i| (doc_key(i * 2), i.to_le_bytes().to_vec()));
    f.append(&root, 1, &mut vec![], || Ok(rows.next()))?;
    assert!(f.segments[0].hot.is_none());
    let mut old = f.clone();
    assert_eq!(f.get(9998)?, Some(4999u64.to_le_bytes().to_vec()));
    assert_eq!(f.get(9999)?, None);
    let mut del = Some((doc_key(9998), vec![]));
    f.append(&root, 2, &mut vec![], || Ok(del.take()))?;
    assert_eq!(f.get(9998)?, None);
    assert!(old.get(9998)?.is_some());
    let sum = f.save(&root, 2)?;
    assert!(Forward::load(&root, 2, sum)?.get(9998)?.is_none());
    assert!(Forward::load(&root, 2, sum ^ 1).is_err());
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path(&root, 1))
        .map_err(from_io)?;
    file.write_all_at(&[0xff], 0).map_err(from_io)?;
    assert!(old.get(0).is_err());
    file.write_all_at(&[0xff], old.segments[0].groups[0].at)
        .map_err(from_io)?;
    assert!(old.get(32).is_err());
    old.segments.clear();
    assert!(old.get(32).is_err());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

// Little-endian on disk. Never serialize a padded Rust struct.
pub(super) type Hint = [u8; 10];
pub(super) fn stamp(key_len: usize, v: &mut Vec<u8>, hints: &[(u64, Hint)]) -> Result<()> {
    if matches!(v.len(), 9 | 17) {
        return Ok(());
    }
    if v.len() < 8 || !v.len().is_multiple_of(8) {
        return Err(bad());
    }
    let n = v.len() / 8 - 1;
    if n == 0 || key_len + 17 + n * 18 > MAX_ROW {
        return Ok(());
    }
    let mut any = false;
    for i in 1..=n {
        let off = number(&v[i * 8..i * 8 + 8])?;
        let hint = hints
            .binary_search_by_key(&off, |x| x.0)
            .map(|j| hints[j].1)
            .unwrap_or_default();
        any |= hint != [0; 10];
        v.extend(hint)
    }
    if any {
        v.push(1)
    } else {
        v.truncate(8 + n * 8)
    }
    Ok(())
}
pub(super) fn strip(v: &mut Vec<u8>, mut collect: impl FnMut(u64, Hint)) -> Result<()> {
    if matches!(v.len(), 9 | 17) || v.len().is_multiple_of(8) {
        return Ok(());
    }
    if v.len() < 27 || v.last() != Some(&1) || !(v.len() - 9).is_multiple_of(18) {
        return Err(bad());
    }
    let n = (v.len() - 9) / 18;
    for i in 0..n {
        let hint: Hint = v[8 + n * 8 + i * 10..8 + n * 8 + i * 10 + 10].try_into().unwrap();
        if hint != [0; 10] {
            collect(number(&v[8 + i * 8..16 + i * 8])?, hint)
        }
    }
    v.truncate(8 + n * 8);
    Ok(())
}
impl Forward {
    pub(super) fn hinted() -> Self {
        Self {
            hinted: true,
            ..Self::default()
        }
    }
    pub(super) fn direct(&self, off: u64, h: Hint, frame: &mut Frame) -> Result<Option<Vec<u8>>> {
        let id = u32::from_le_bytes(h[..4].try_into().unwrap()) as u64;
        let at = u32::from_le_bytes(h[4..8].try_into().unwrap()) as u64;
        let n = u16::from_le_bytes(h[8..].try_into().unwrap()) as usize;
        if !self.hinted || id == 0 || n == 65535 {
            return self.read_mode(off, frame, true);
        }
        if !self.checked_live(off)? {
            return Ok(None);
        }
        let i = if self.managed {
            self.segments
                .partition_point(|s| s.groups[0].first <= off)
                .wrapping_sub(1)
        } else {
            self.segments.binary_search_by_key(&id, |s| s.id).unwrap_or(usize::MAX)
        };
        if self.segments.get(i).is_none_or(|s| s.id != id) {
            return self.read_mode(off, frame, true);
        };
        let s = &self.segments[i];
        if n < 17 || at + n as u64 > s.groups[0].at {
            return Err(bad());
        }
        frame.tag = None;
        frame.bytes.resize(n, 0);
        s.file.read_exact_at(&mut frame.bytes, at).map_err(from_io)?;
        let b = &frame.bytes;
        if checksum(&b[..n - 4]).to_le_bytes() != b[n - 4..]
            || number(&b[..8])? != off
            || u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize != n - 16
        {
            return Err(bad());
        }
        #[cfg(test)]
        pipeline::measure(|d| {
            d.direct_reads += 1;
            d.forward_reads += 1;
            d.forward_bytes += n as u64;
        });
        Ok(Some(if self.vertical {
            vertical::unpack(s, off, &b[12..n - 4], true)?
        } else {
            b[12..n - 4].to_vec()
        }))
    }
}

#[test]
fn direct_checks_identity_crc_and_fallbacks() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("hint13");
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut f = Forward::hinted();
    let mut rows = [
        (doc_key(1), vec![8; 10]),
        (doc_key(5), vec![4; 10]),
        (doc_key(7), vec![7; 65520]),
    ]
    .into_iter();
    let mut hints = vec![];
    f.append(&root, 1, &mut hints, || Ok(rows.next()))?;
    assert_eq!(hints.len(), 2);
    let mut frame = Frame::default();
    let h = hints[0].1;
    assert_eq!(f.direct(1, h, &mut frame)?, Some(vec![8; 10]));
    assert!(f.direct(5, h, &mut frame).is_err());
    let mut stale = h;
    stale[0] = 42;
    assert_eq!(f.direct(1, stale, &mut frame)?, Some(vec![8; 10]));
    assert_eq!(f.direct(7, [0; 10], &mut frame)?.unwrap().len(), 65520);
    let mut row = vec![];
    for n in [12, 1, 5, 7] {
        write_u64(&mut row, n)
    }
    let copy = row.clone();
    stamp(2, &mut row, &hints)?;
    let mut got = vec![];
    strip(&mut row, |off, h| got.push((off, h)))?;
    assert_eq!(got, hints);
    assert_eq!(row, copy);
    let mut del = Some((doc_key(1), vec![]));
    f.append(&root, 2, &mut vec![], || Ok(del.take()))?;
    assert_eq!(f.direct(1, h, &mut frame)?, None);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path(&root, 1))
        .map_err(from_io)?;
    file.write_all_at(&[0xff], 26 + 12).map_err(from_io)?;
    assert!(f.direct(5, hints[1].1, &mut frame).is_err());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

impl Forward {
    fn fill_bytes(&self, at: u64, count: u64, buf: &mut [u8]) -> usize {
        let n = buf.len().min(count.saturating_sub(at).div_ceil(8) as usize);
        for (i, b) in buf[..n].iter_mut().enumerate() {
            let off = at + i as u64 * 8;
            *b = match self.bits.get(&(off >> 16)).map(AsRef::as_ref) {
                None => 0,
                Some(Container::Bits(v)) => (v[off as u16 as usize / 64] >> (off % 64)) as u8,
                Some(a) => (0..8).fold(0, |v, j| v | ((a.has(off as u16 + j) as u8) << j)),
            };
            if count - off < 8 {
                *b &= (1 << (count - off)) - 1
            }
        }
        n
    }
}
#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl LiveCut {
    pub(in super::super) fn membership_reader(&self) -> Result<Box<dyn Read + Send>> {
        struct Bits(Arc<Forward>, u64, u64);
        impl Read for Bits {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.fill_bytes(self.1, self.2, buf);
                self.1 += 8 * n as u64;
                Ok(n)
            }
        }
        Ok(Box::new(Bits(
            self.forward.clone().ok_or_else(bad)?,
            0,
            self.head.count,
        )))
    }
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl Forward {
    pub(super) fn export_paths(&self, root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        out.extend(self.segments.iter().map(|s| path(root, s.id)));
        out.extend(
            self.chain
                .get()
                .ok_or_else(bad)?
                .iter()
                .map(|(id, _, _)| managed::bitmap(root, *id)),
        );
        Ok(())
    }
}
