//! Bounded eight-way merge. Inputs are immutable. The old manifest remains
//! authoritative until every output is synced and the new manifest is durable.
use super::*;
use std::time::Duration;
const FAN: usize = 8;
const WINDOW: usize = 16 * PAGE;
const RATE: u64 = 256 << 20;

// A cursor verifies every frame before exposing its payload. It never calls
// Run::read, so long scans do not evict the shared foreground cache.
struct Input<'a> {
    r: &'a Run,
    pos: usize,
    first: usize,
    buf: Vec<u8>,
}
impl<'a> Input<'a> {
    fn new(r: &'a Run, pos: usize) -> Self {
        Self {
            r,
            pos,
            first: usize::MAX,
            buf: Vec::with_capacity(WINDOW),
        }
    }
    fn read(&mut self, mut dst: &mut [u8]) -> Result<()> {
        if self.pos > self.r.len || dst.len() > self.r.len - self.pos {
            return Err(bad());
        }
        while !dst.is_empty() {
            let i = self.pos / DATA;
            if i < self.first || i >= self.first + self.buf.len() / PAGE {
                self.first = i;
                self.buf.resize(WINDOW.min((self.r.len.div_ceil(DATA) - i) * PAGE), 0);
                #[cfg(feature = "index-codecs")]
                if self.r.directory.is_some() {
                    for (j, frame) in self.buf.chunks_exact_mut(PAGE).enumerate() {
                        frame.copy_from_slice(&self.r.frame((i + j) as u32)?);
                    }
                    continue;
                }
                self.r
                    .file
                    .read_exact_at(&mut self.buf, (i * PAGE) as u64)
                    .map_err(from_io)?;
                for (j, b) in self.buf.chunks_exact(PAGE).enumerate() {
                    check(b)?;
                    if b[..8] != self.r.start.to_le_bytes() || b[8..12] != ((i + j) as u32).to_le_bytes() {
                        return Err(bad());
                    }
                }
            }
            let off = self.pos % DATA;
            let at = (i - self.first) * PAGE + 12 + off;
            let n = dst.len().min(DATA - off);
            dst[..n].copy_from_slice(&self.buf[at..at + n]);
            self.pos += n;
            dst = &mut dst[n..];
        }
        Ok(())
    }
    fn varint(&mut self) -> Result<usize> {
        decode(|| {
            let mut b = [0];
            self.read(&mut b)?;
            Ok(b[0])
        })
        .map(|v| v as usize)
    }
    fn word(&mut self) -> Result<usize> {
        if self.r.wide {
            let mut b = [0; 8];
            self.read(&mut b)?;
            return usize::try_from(u64::from_le_bytes(b)).map_err(|_| bad());
        }
        let mut v = [0; 4];
        self.read(&mut v)?;
        Ok(u32::from_le_bytes(v) as usize)
    }
}
struct Source<'a> {
    #[cfg(not(feature = "ordered-runs"))]
    dir: Input<'a>,
    data: Input<'a>,
    stop: usize,
    hash: u32,
    key: Vec<u8>,
    size: usize,
    base: u32,
}
impl<'a> Source<'a> {
    fn new(r: &'a Run, base: u32) -> Result<Self> {
        let start = Input::new(r, 0).word()?;
        let mut dir = Input::new(r, r.width() * r.buckets);
        let stop = dir.word()?;
        if dir.word()? != stop || stop > r.len || start > stop {
            return Err(bad());
        }
        let mut s = Self {
            #[cfg(not(feature = "ordered-runs"))]
            dir,
            data: Input::new(r, start),
            stop,
            base,
            key: vec![],
            hash: 0,
            size: 0,
        };
        s.next()?;
        Ok(s)
    }
    fn next(&mut self) -> Result<()> {
        self.key.clear();
        if self.data.pos == self.stop {
            return Ok(());
        }
        let n = self.data.varint()?;
        if n == 0 || n > crate::MAX_FILE_BYTES + 2 {
            return Err(bad());
        }
        self.key.resize(n, 0);
        self.data.read(&mut self.key)?;
        self.hash = checksum(&self.key);
        self.size = self.data.varint()?;
        if self.data.pos > self.stop
            || self.size > self.stop - self.data.pos
            || self.size == 0
            || (self.key[0] == 0 && self.size != 8)
        {
            return Err(bad());
        }
        Ok(())
    }
}
struct Pace {
    since: Instant,
    bytes: u64,
}
impl Pace {
    fn account(&mut self, n: usize) {
        self.bytes += n as u64;
        if self.bytes >= 1 << 20 {
            let budget = Duration::from_secs_f64(self.bytes as f64 / RATE as f64);
            if let Some(wait) = budget.checked_sub(self.since.elapsed()) {
                std::thread::sleep(wait)
            }
            self.bytes = 0;
            self.since = Instant::now();
        }
    }
}
// Directory and payload have disjoint page-aligned extents. Write both
// sequentially with positional IO, without a run-sized offset vector.
struct Output<'a> {
    file: &'a PageFile,
    #[cfg(feature = "index-codecs")]
    writer: Option<&'a std::cell::RefCell<frames::Writer>>,
    start: u64,
    pos: usize,
    buf: Vec<u8>,
}
impl<'a> Output<'a> {
    fn new(file: &'a PageFile, start: u64, pos: usize) -> Self {
        Self {
            file,
            #[cfg(feature = "index-codecs")]
            writer: None,
            start,
            pos,
            buf: Vec::with_capacity(WINDOW),
        }
    }
    fn drain(&mut self, pace: &mut Pace) -> Result<()> {
        let offset = self.pos.div_ceil(DATA) * PAGE - self.buf.len();
        #[cfg(feature = "index-codecs")]
        if let Some(w) = self.writer {
            let written = w.borrow_mut().append(self.file, offset / PAGE, &self.buf)?;
            pace.account(written);
            self.buf.clear();
            return Ok(());
        }
        self.file.write_all_at(&self.buf, offset as u64).map_err(from_io)?;
        pace.account(self.buf.len());
        self.buf.clear();
        Ok(())
    }
    fn write(&mut self, mut b: &[u8], pace: &mut Pace) -> Result<()> {
        while !b.is_empty() {
            let off = self.pos % DATA;
            if off == 0 {
                write_u64(&mut self.buf, self.start);
                write_u32(&mut self.buf, u32::try_from(self.pos / DATA).map_err(|_| limit())?)
            }
            let n = b.len().min(DATA - off);
            self.buf.extend_from_slice(&b[..n]);
            self.pos += n;
            b = &b[n..];
            if off + n == DATA {
                let crc = checksum(&self.buf[self.buf.len() + 4 - PAGE..]);
                write_u32(&mut self.buf, crc);
                if self.buf.len() == WINDOW {
                    self.drain(pace)?
                }
            }
        }
        Ok(())
    }
    fn word(&mut self, x: usize, pace: &mut Pace) -> Result<()> {
        self.write(&(x as u64).to_le_bytes(), pace)
    }
    fn close(&mut self, pace: &mut Pace) -> Result<()> {
        let pad = (DATA - self.pos % DATA) % DATA;
        self.write(&[0; DATA][..pad], pace)?;
        self.drain(pace)
    }
}
pub(in crate::index::segments) fn merge(root: &Path, parts: &[Arc<Run>], stats: &Stats) -> Result<Run> {
    let first = &parts[0];
    let last = parts.last().unwrap();
    let start = first.start;
    let end = last.end;
    let n: usize = parts.iter().map(|r| r.buckets).sum();
    if n > u32::MAX as usize || end - start > u32::MAX as u64 {
        return Err(limit());
    }
    let level = parts
        .iter()
        .map(|r| r.level)
        .max()
        .and_then(|l| l.checked_add(1))
        .ok_or_else(limit)?;
    let mut inputs = Vec::new();
    for r in parts {
        inputs.push(Source::new(r, (r.start - start) as u32)?)
    }
    let tmp = root.join(format!("merge-{start}-staging"));
    let file = staged(&tmp, &path(root, start, end, level)).map_err(from_io)?;
    let mut pace = Pace {
        since: Instant::now(),
        bytes: 0,
    };
    let mut dir = Output::new(&file, start, 0);
    let begin = (8 * (n + 2 + (end - start) as usize)).div_ceil(DATA) * DATA;
    let mut out = Output::new(&file, start, begin);
    #[cfg(feature = "index-codecs")]
    let codec = stats.codec.load(Relaxed);
    #[cfg(feature = "index-codecs")]
    let fast = codec == 2;
    #[cfg(feature = "index-codecs")]
    let encoder = if codec == 0 {
        None
    } else {
        Some(std::cell::RefCell::new(frames::Writer::new(
            root,
            level == 1 || fast,
            begin / DATA,
            start,
        )?))
    };
    #[cfg(feature = "index-codecs")]
    {
        dir.writer = encoder.as_ref();
        out.writer = encoder.as_ref();
    }
    #[cfg(feature = "ordered-runs")]
    ordered::write(root, parts, &mut inputs, &mut dir, &mut out, &mut pace)?;
    #[cfg(not(feature = "ordered-runs"))]
    {
        let mut slot = 0;
        let mut buffer = [0u8; PAGE];
        let mut header = Vec::new();
        let mut first_id = Vec::new();
        while let Some(s) = inputs.iter_mut().filter(|s| !s.key.is_empty()).min_by_key(|s| s.hash) {
            let at = ((s.hash as u64 * n as u64) >> 32) as usize;
            while slot <= at {
                dir.word(out.pos, &mut pace)?;
                slot += 1
            }
            // Delta codes are translation invariant except for each list's first ID.
            first_id.clear();
            if s.key[0] != 0 {
                let old = s.data.pos;
                let raw = s.data.varint()?;
                let (local, inline) = if s.data.r.wide { (raw >> 1, raw & 1) } else { (raw, 0) };
                if local as u64 >= s.data.r.end - s.data.r.start {
                    return Err(bad());
                }
                s.size = s.size.checked_sub(s.data.pos - old).ok_or_else(bad)?;
                var(&mut first_id, 2 * (local as u64 + s.base as u64) + inline as u64);
            }
            header.clear();
            var(&mut header, s.key.len() as u64);
            header.extend(&s.key);
            var(&mut header, (s.size + first_id.len()) as u64);
            header.extend(&first_id);
            out.write(&header, &mut pace)?;
            while s.size > 0 {
                let len = buffer.len().min(s.size);
                let bytes = &mut buffer[..len];
                s.data.read(bytes)?;
                out.write(bytes, &mut pace)?;
                s.size -= len;
            }
            s.next()?;
        }
        while slot <= n {
            dir.word(out.pos, &mut pace)?;
            slot += 1
        }
        for s in &mut inputs {
            let r = s.data.r;
            for _ in r.start..r.end {
                dir.word(out.pos, &mut pace)?;
                let next = s.dir.word()?;
                if next < s.data.pos || next > r.len {
                    return Err(bad());
                }
                while s.data.pos < next {
                    let m = buffer.len().min(next - s.data.pos);
                    s.data.read(&mut buffer[..m])?;
                    out.write(&buffer[..m], &mut pace)?;
                }
            }
            if s.data.pos != r.len {
                return Err(bad());
            }
        }
    }
    let len = out.pos;
    dir.word(len, &mut pace)?;
    dir.close(&mut pace)?;
    out.close(&mut pace)?;
    if dir.pos != begin {
        return Err(bad());
    }
    let footer_at = (out.pos / DATA * PAGE) as u64;
    #[cfg(feature = "index-codecs")]
    let (encoding, footer_at) = if let Some(writer) = encoder {
        (
            if level == 1 || fast { 2 } else { 1 },
            writer.into_inner().finish(&file, len.div_ceil(DATA))?,
        )
    } else {
        (0, footer_at)
    };
    #[cfg(not(feature = "index-codecs"))]
    let encoding = 0;
    let mut footer = WIDE.to_vec();
    footer.push(encoding);
    write_u64(&mut footer, start);
    write_u64(&mut footer, end);
    footer.extend(last.chain);
    write_u64(&mut footer, len as u64);
    write_u32(&mut footer, n as u32);
    write_str(&mut footer, parts.iter().map(|r| r.min.as_str()).min().unwrap());
    footer.push(parts.iter().any(|r| r.has_masks) as u8);
    footer.push(level);
    #[cfg(feature = "ordered-runs")]
    {
        write_u32(&mut footer, (end - start) as u32);
        write_str(&mut footer, parts.iter().map(|r| r.min.as_str()).min().unwrap());
    }
    #[cfg(not(feature = "ordered-runs"))]
    for r in parts {
        for (id, key) in &r.groups {
            write_u32(&mut footer, *id + (r.start - start) as u32);
            write_str(&mut footer, key)
        }
    }
    finish(&mut footer);
    file.write_all_at(&footer, footer_at).map_err(from_io)?;
    file.sync_all().map_err(from_io)?;
    fs::rename(&tmp, path(root, start, end, level)).map_err(from_io)?;
    File::open(root).and_then(|f| f.sync_all()).map_err(from_io)?;
    stats.bytes[1].fetch_add(logical(&file).map_err(from_io)?, Relaxed);
    Run::open(root, start, footer, first.cache.clone())
}

// The 006 directory uses u64 logical addresses and 48-bit physical addresses.
// Checked page ordinals, posting IDs and hash bucket counts are still u32.
const MAX_MERGE_INPUT: usize = (u32::MAX as usize).saturating_mul(DATA) / 4;
fn within_budget(mut sizes: impl Iterator<Item = usize>) -> bool {
    sizes.try_fold(MAX_MERGE_INPUT, usize::checked_sub).is_some()
}
#[test]
fn merge_input_limit_is_inclusive_and_cannot_wrap() {
    assert!(within_budget([MAX_MERGE_INPUT - 1, 1].into_iter()));
    assert!(!within_budget([MAX_MERGE_INPUT, 1].into_iter()));
    assert!(!within_budget([1, usize::MAX].into_iter()));
}
// Consume the oldest eight at the lowest eligible level. Merging the
// newest eight of nine leaves a stranded older leaf below the new parent.
// Previously fragmented stores may need one mixed carry under pressure.
pub(in crate::index::segments) fn available(
    runs: &[Arc<Run>],
    deep: bool,
    other: Option<&Compaction>,
) -> Option<Vec<Arc<Run>>> {
    // Mixed-level emergency carries are only scheduled with both slots idle.
    let overlap = |g: &[Arc<Run>]| {
        other.is_some_and(|t| g[0].start < t.inputs.last().unwrap().end && t.inputs[0].start < g.last().unwrap().end)
    };
    let selected = runs
        .windows(FAN)
        .filter(|g| (g[0].level > 0) == deep && g.iter().all(|r| r.level == g[0].level) && !overlap(g) && eligible(g))
        .min_by_key(|g| g[0].level);
    if let Some(g) = selected {
        return Some(g.to_vec());
    }
    if deep && other.is_none() && at_pressure(runs) {
        return group(runs);
    }
    None
}
fn eligible(g: &[Arc<Run>]) -> bool {
    g.iter().all(|r| r.packed && r.level < u8::MAX)
        && within_budget(g.iter().map(|r| r.len))
        && g[FAN - 1].end - g[0].start <= u32::MAX as u64
        && g.iter().map(|r| r.buckets as u64).sum::<u64>() <= u32::MAX as u64
}
pub(in crate::index::segments) fn group(runs: &[Arc<Run>]) -> Option<Vec<Arc<Run>>> {
    let eligible = runs.windows(FAN).filter(|g| eligible(g));
    eligible
        .clone()
        .filter(|g| g.iter().all(|r| r.level == g[0].level))
        .min_by_key(|g| g[0].level)
        .or_else(|| {
            if at_pressure(runs) {
                eligible.min_by_key(|g| g.iter().map(|r| r.len).sum::<usize>())
            } else {
                None
            }
        })
        .map(|g| g.to_vec())
}
pub(in crate::index::segments) fn retire(root: &Path, inputs: &[Arc<Run>]) -> Result<()> {
    for r in inputs {
        crate::index::segments::retire_export_file(path(root, r.start, r.end, r.level)).map_err(from_io)?
    }
    Ok(())
}

#[cfg(all(feature = "native-live", not(feature = "disk-live")))]
pub(in crate::index::segments) mod native;

#[cfg(feature = "ordered-runs")]
mod ordered;
#[cfg(any(feature = "ordered-runs", all(feature = "native-live", not(feature = "disk-live"))))]
mod spill;
