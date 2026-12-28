//! Prototype (P10 step 1), opt-in: the dictionary and postings of a saved view in sealed 16 KiB pages, read for
//! the terms a query asks for. The root, read whole, holds the document table and where each dictionary segment
//! starts. Dictionary and postings are one byte stream cut into pages; a range may span pages.
use super::saved::{string_out, take, text, word, CAP};
use super::*;
use std::cell::RefCell;

pub(super) const IPAGE: u64 = 16384;
const IPAY: usize = IPAGE as usize - 16;

fn aad(domain: &[u8], generation: u64, seq: u64, index: u64) -> Vec<u8> {
    let mut a = domain.to_vec();
    for x in [generation, seq, index] {
        a.extend(x.to_be_bytes());
    }
    a
}

struct Segment {
    first: String,
    off: u64,
    len: u64,
}

/// Lays out postings then dictionary segments. Returns the stream and appends the segment table to `root`.
pub(super) fn layout(post: &BTreeMap<String, List>, root: &mut Vec<u8>) -> R<Vec<u8>> {
    let mut stream = vec![];
    let mut entries = vec![];
    for (term, l) in post {
        entries.push((term, l.p.len() as u64, stream.len() as u64));
        for &(j, tf) in &l.p {
            stream.extend((((j as u64) << 32) | tf as u64).to_be_bytes());
        }
        require(stream.len() <= CAP, "rank cap")?;
    }
    let mut segments: Vec<Segment> = vec![];
    for (term, df, off) in entries {
        let size = (24 + term.len()) as u64;
        if segments.last().is_none_or(|s| s.len + size > IPAY as u64) {
            segments.push(Segment {
                first: term.clone(),
                off: stream.len() as u64,
                len: 0,
            });
        }
        string_out(&mut stream, term);
        word(&mut stream, df);
        word(&mut stream, off);
        segments.last_mut().ok_or_else(bad)?.len += size;
        require(stream.len() <= CAP, "rank cap")?;
    }
    word(root, stream.len() as u64);
    word(root, segments.len() as u64);
    for s in segments {
        string_out(root, &s.first);
        word(root, s.off);
        word(root, s.len);
    }
    Ok(stream)
}

/// Seals the stream into pages written from `at`. Returns how many.
pub(super) fn write(
    f: &File,
    at: u64,
    key: &LessSafeKey,
    domain: &[u8],
    generation: u64,
    seq: u64,
    stream: &[u8],
) -> R<u64> {
    let mut count = 0;
    for chunk in stream.chunks(IPAY) {
        let mut plain = chunk.to_vec();
        plain.resize(IPAY, 0);
        let page = seal(key, count, &aad(domain, generation, seq, count), plain)?;
        f.write_all_at(&page, at + count * IPAGE)?;
        count += 1;
    }
    Ok(count)
}

pub(super) struct Lazy {
    file: File,
    at: u64,
    pages: u64,
    key: LessSafeKey,
    domain: Vec<u8>,
    generation: u64,
    seq: u64,
    len: u64,
    segments: Vec<Segment>,
    /// The page read last: neighbouring entries and short lists share one.
    last: RefCell<Option<(u64, Vec<u8>)>>,
}

impl Lazy {
    /// `b` is the part of the root that follows the document table.
    #[allow(clippy::too_many_arguments)] // the parts of one saved file's identity
    pub(super) fn parse(
        b: &mut &[u8],
        file: File,
        at: u64,
        pages: u64,
        key: LessSafeKey,
        domain: Vec<u8>,
        generation: u64,
        seq: u64,
    ) -> R<Self> {
        let len = take(b)?;
        require(len.div_ceil(IPAY as u64) == pages, "rank pages")?;
        let n = usize::try_from(take(b)?).map_err(err)?;
        require(n <= b.len() / 24, "rank segments")?;
        let mut segments: Vec<Segment> = Vec::with_capacity(n);
        for _ in 0..n {
            let s = Segment {
                first: text(b)?,
                off: take(b)?,
                len: take(b)?,
            };
            require(
                s.off.checked_add(s.len).is_some_and(|end| end <= len)
                    && segments.last().is_none_or(|p| p.first < s.first),
                "rank segment",
            )?;
            segments.push(s);
        }
        require(b.is_empty(), "rank trailing")?;
        Ok(Self {
            file,
            at,
            pages,
            key,
            domain,
            generation,
            seq,
            len,
            segments,
            last: RefCell::new(None),
        })
    }
    fn page(&self, i: u64) -> R<Vec<u8>> {
        require(i < self.pages, "rank page")?;
        let sealed = read(&self.file, self.at + i * IPAGE, IPAGE as usize)?;
        open(&self.key, i, &aad(&self.domain, self.generation, self.seq, i), sealed)
    }
    fn range(&self, mut pos: u64, len: u64) -> R<Vec<u8>> {
        require(pos.checked_add(len).is_some_and(|end| end <= self.len), "rank range")?;
        let mut out = Vec::with_capacity(len as usize);
        while (out.len() as u64) < len {
            let i = pos / IPAY as u64;
            let mut last = self.last.borrow_mut();
            if last.as_ref().map(|x| x.0) != Some(i) {
                *last = Some((i, self.page(i)?));
            }
            let start = (pos % IPAY as u64) as usize;
            let m = (len as usize - out.len()).min(IPAY - start);
            out.extend_from_slice(&last.as_ref().ok_or_else(bad)?.1[start..start + m]);
            pos += m as u64;
        }
        Ok(out)
    }
    /// The `(document, term frequency)` pairs of a term, or none when no document has it.
    pub(super) fn lookup(&self, term: &str, docs: usize) -> R<Option<Vec<u64>>> {
        let at = self.segments.partition_point(|s| s.first.as_str() <= term);
        let Some(s) = at.checked_sub(1).map(|i| &self.segments[i]) else {
            return Ok(None);
        };
        let data = self.range(s.off, s.len)?;
        let mut b = data.as_slice();
        while !b.is_empty() {
            let found = text(&mut b)?;
            let n = take(&mut b)?;
            let off = take(&mut b)?;
            if found == term {
                require(n > 0 && n <= docs as u64, "rank list")?;
                let raw = self.range(off, n * 8)?;
                return Ok(Some(raw.chunks_exact(8).map(u).collect()));
            }
        }
        Ok(None)
    }
    pub(super) fn scrub(&self) -> R<()> {
        (0..self.pages).try_for_each(|i| self.page(i).map(drop))
    }
}
