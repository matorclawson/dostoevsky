//! A cache hit must attest to the same journal bytes and chain predecessor.
//! Keep normalized tokens rather than speculative IDs (assigned at the cut).
use super::*;
use std::collections::VecDeque;
const CAP: usize = 16 << 20;
#[derive(Default)]
pub(in super::super) struct Hints {
    pub(super) direct: Option<Vec<u8>>,
    rows: VecDeque<(u64, Box<[u8]>)>,
    bytes: usize,
}
pub(super) struct Hint<'a> {
    pub chain: [u8; 32],
    pub state: Option<String>,
    pub target: Option<u64>,
    pub tokens: &'a [u8],
}
impl Hints {
    pub(in super::super) fn add(
        &mut self,
        r: &Record,
        prev: [u8; 32],
        next: [u8; 32],
        meta: &crate::handles::EventMeta,
        mut data: Vec<u8>,
    ) {
        let Some(v) = r.value.get() else { return };
        #[cfg(test)]
        if std::env::var_os("V21_SORTED_HINTS").is_some() && data.get(4) != Some(&255) {
            let mut c = Cursor::new(&data[4..]);
            let mut terms = Vec::new();
            while !c.finished() {
                let Some(n) = c.u8() else { return };
                let Some(t) = c.take(n as usize) else { return };
                terms.push(t);
            }
            terms.sort_unstable();
            terms.dedup();
            let mut sorted = vec![0; 4];
            sorted.push(0); // Zero cannot be a token length.
            for t in terms {
                sorted.push(t.len() as u8);
                sorted.extend_from_slice(t);
            }
            let n = (sorted.len() - 4) as u32;
            sorted[..4].copy_from_slice(&n.to_le_bytes());
            data = sorted;
        }
        if v.len() + data.len() + r.id.len() > CAP / 8 {
            return;
        }
        data.extend(prev);
        data.extend(next);
        write_u64(&mut data, meta.supersedes_offset.unwrap_or(u64::MAX));
        write_str(&mut data, meta.state_key.as_deref().unwrap_or(""));
        data.push(meta.state_key.is_some() as u8);
        data.extend(r.id.as_bytes());
        data.extend(v);
        if let Some(buf) = &mut self.direct {
            if buf.len() + data.len() + 12 <= 2 << 20 {
                write_u64(buf, r.offset as u64);
                write_u32(buf, data.len() as u32);
                buf.extend_from_slice(&data);
            }
            return;
        }
        self.bytes += data.len() + 32;
        self.rows.push_back((r.offset as u64, data.into_boxed_slice()));
        while self.bytes > CAP {
            self.pop();
        }
    }
    pub(super) fn discard_before(&mut self, end: u64) {
        while self.rows.front().is_some_and(|(id, _)| *id < end) {
            self.pop();
        }
    }
    fn pop(&mut self) -> Option<Box<[u8]>> {
        let (_, data) = self.rows.pop_front()?;
        self.bytes -= data.len() + 32;
        Some(data)
    }
    pub(super) fn take(&mut self, lo: u64, hi: u64) -> HashMap<u64, Box<[u8]>> {
        let mut got = HashMap::new();
        while let Some(&(id, _)) = self.rows.front() {
            if id >= hi {
                break;
            }
            let b = self.pop().unwrap();
            if id >= lo {
                got.insert(id, b);
            }
        }
        got
    }
}
pub(super) fn check<'a>(data: &'a [u8], r: &Record, prev: [u8; 32]) -> Option<Hint<'a>> {
    let mut c = Cursor::new(data);
    let n = c.u32()? as usize;
    let tokens = c.take(n)?;
    if c.take(32)? != prev {
        return None;
    }
    let chain = c.take(32)?.try_into().ok()?;
    let target = c.u64()?;
    let s = c.str()?;
    let state = (c.u8()? != 0).then_some(s);
    let v = r.value.get()?;
    if c.take(r.id.len())? != r.id.as_bytes() || c.take(v.len())? != v || !c.finished() {
        return None;
    }
    Some(Hint {
        chain,
        state,
        target: (target != u64::MAX).then_some(target),
        tokens,
    })
}
impl SegmentWriter {
    /// Enable bounded, process-local handoff for subsequent prepared publications.
    pub fn enable_delta_hints(&self) {
        self.hints.lock().unwrap().get_or_insert_with(Hints::default);
    }
}

// Advisory only. Never use sketch results to decide visibility.
const M: usize = 2048;
struct Hll([u8; M * 6 / 8]);
impl Default for Hll {
    fn default() -> Self {
        Self([0; M * 6 / 8])
    }
}
impl Hll {
    fn register(&self, i: usize) -> u8 {
        let p = i * 6 / 8;
        let bits = self.0[p] as u16 | ((self.0.get(p + 1).copied().unwrap_or(0) as u16) << 8);
        ((bits >> (i * 6 % 8)) & 63) as u8
    }
    fn add(&mut self, h: u64) {
        let i = h as usize & (M - 1);
        let rank = ((h >> 11).leading_zeros() - 10) as u8;
        if rank <= self.register(i) {
            return;
        }
        let p = i * 6 / 8;
        let shift = i * 6 % 8;
        let bits = (rank as u16) << shift;
        let mask = 63u16 << shift;
        self.0[p] = (self.0[p] & !(mask as u8)) | bits as u8;
        if shift > 2 {
            self.0[p + 1] = (self.0[p + 1] & !((mask >> 8) as u8)) | (bits >> 8) as u8
        }
    }
    fn estimate(&self) -> f64 {
        let mut zero = 0;
        let mut sum = 0.;
        for i in 0..M {
            let r = self.register(i);
            zero += usize::from(r == 0);
            sum += 1. / (1u64 << r) as f64;
        }
        let m = M as f64;
        let raw = 0.7213 / (1. + 1.079 / m) * m * m / sum;
        if raw <= 2.5 * m && zero > 0 {
            m * (m / zero as f64).ln()
        } else {
            raw
        }
    }
}
#[derive(Default)]
pub(in super::super) struct Shape {
    start: u64,
    end: u64,
    effects: u64,
    keys: Hll,
    pairs: Hll,
}
impl Shape {
    pub(in super::super) fn observe(&mut self, off: u64, key: &str, order: u64, effect: bool) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if self.end != off {
            *self = Self {
                start: off,
                end: off,
                ..Default::default()
            }
        }
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        self.keys.add(h.finish());
        h.write_u64(order);
        self.pairs.add(h.finish());
        self.end = off + 1;
        self.effects += u64::from(effect);
    }
    // Move the covered interval out under the publication lock. Concurrent
    // publications after this cut start a separate pair of sketches.
    pub(super) fn take(&mut self, start: u64, end: u64) -> Option<Self> {
        if self.end > end {
            return None;
        }
        let old = std::mem::replace(
            self,
            Self {
                start: end,
                end,
                ..Default::default()
            },
        );
        (old.start == start && old.end == end && start < end).then_some(old)
    }
    pub(super) fn prefer_replay(&self) -> bool {
        let d = (self.end - self.start) as f64;
        let k = self.keys.estimate().min(d);
        let p = self.pairs.estimate().min(d);
        // Exact pair_count - key_count lower-bounds non-maximal occurrences.
        // Leave room for estimation error. Effect-heavy retries are a separate heuristic.
        #[cfg(test)]
        if d > 65536. {
            eprintln!("shape d={d} keys={k:.1} pairs={p:.1} effects={}", self.effects);
        }
        p - k >= 0.55 * d || (k < 0.05 * d && self.effects as f64 >= 0.5 * d)
    }
    #[cfg(test)]
    pub(super) fn charge(&self) -> usize {
        size_of::<Self>()
    }
}
#[cfg(test)]
#[test]
fn delta_shape_rejects_holes_and_evictions() {
    let mut s = Shape::default();
    s.observe(2, "k", 1, false);
    assert!(s.take(0, 3).is_none());
    assert_eq!(size_of::<Hll>(), 1536);
    for (n, kind, replay) in [
        (200000, 0, false),
        (262145, 1, true),
        (200000, 2, false),
        (250000, 3, true),
    ] {
        let mut shape = Shape::default();
        for i in 0..n {
            let order = match kind {
                1 => 1 + i / 1000,
                2 if i < 3000 => 1 + i / 1000,
                2 => 4,
                _ => 1,
            };
            shape.observe(i, &format!("k{}", i % 1000), order, kind == 3 && i % 2 == 0);
        }
        assert!(shape.take(0, n - 1).is_none());
        assert_eq!(shape.take(0, n).unwrap().prefer_replay(), replay);
    }
}
#[cfg(test)]
impl Hints {
    pub(super) fn charge(&self) -> usize {
        self.bytes
    }
}
