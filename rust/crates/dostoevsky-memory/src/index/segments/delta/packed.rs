//! A packed batch owns immutable bytes and offsets. Each key occurs once.
//! Offset order is also key order. The input came from the checked fold.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
type Head<'a> = Reverse<(&'a [u8], usize, usize)>;

pub(super) const MAX: usize = 32;
pub(super) struct Batch {
    data: Vec<u8>,
    offsets: Vec<u32>,
    filter: Vec<u64>,
}
fn fingerprint(k: &[u8]) -> (usize, u64) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    k.hash(&mut h);
    let x = h.finish();
    (
        (x >> 32) as usize,
        (1 << (x & 63)) | (1 << ((x >> 6) & 63)) | (1 << ((x >> 12) & 63)),
    )
}
impl Batch {
    #[cfg(feature = "live-flat")]
    pub(super) fn pack_flat(rows: Writes, cap: usize) -> Result<Self> {
        let mut data = Vec::new();
        let mut offsets = Vec::new();
        let mut hashes = Vec::new();
        rows.visit(|k, v| {
            offsets.push(data.len() as u32);
            hashes.push(fingerprint(k));
            write_u32(&mut data, k.len() as u32);
            data.extend(k);
            data.extend(v);
        });
        let words = offsets.len().div_ceil(5).max(1);
        if data.len() + 4 * (offsets.len() + 1) + 8 * words > cap {
            return Err(limit());
        }
        offsets.push(data.len() as u32);
        data.shrink_to_fit();
        offsets.shrink_to_fit();
        let mut filter = vec![0; words];
        for (i, m) in hashes {
            filter[i % words] |= m
        }
        Ok(Self { data, offsets, filter })
    }
    pub(super) fn pack(rows: Rows, limit_bytes: usize) -> Result<Self> {
        let bytes = rows.iter().try_fold(0usize, |n, (k, v)| {
            n.checked_add(4 + k.len() + v.len()).ok_or_else(limit)
        })?;
        let n = rows.len();
        let words = n.div_ceil(5).max(1);
        if bytes > u32::MAX as usize || bytes + 4 * (n + 1) + 8 * words > limit_bytes {
            return Err(limit());
        }
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        if lab16::width() > 1 && rows.len() >= 512 {
            let p = lab16::width();
            let mut iter16 = rows.into_iter();
            let groups = (0..p)
                .map(|_| iter16.by_ref().take(n.div_ceil(p)).collect::<Vec<_>>())
                .collect();
            let pieces = lab16::map(p, groups, |chunk| {
                let capacity = chunk.iter().map(|(k, v)| 4 + k.len() + v.len()).sum();
                let mut data = Vec::with_capacity(capacity);
                let mut offsets = Vec::with_capacity(chunk.len());
                let mut filter = vec![0; words];
                for (k, v) in chunk {
                    let (i, mask) = fingerprint(&k);
                    filter[i % words] |= mask;
                    offsets.push(data.len() as u32);
                    write_u32(&mut data, k.len() as u32);
                    data.extend_from_slice(&k);
                    data.extend_from_slice(&v);
                }
                Ok((data, offsets, filter))
            })?;
            let mut data = Vec::with_capacity(bytes);
            let mut offsets = Vec::with_capacity(n + 1);
            let mut filter = vec![0; words];
            for (piece, local, bits) in pieces {
                for (word, mask) in filter.iter_mut().zip(bits) {
                    *word |= mask
                }
                offsets.extend(local.into_iter().map(|o| o + data.len() as u32));
                data.extend_from_slice(&piece);
            }
            offsets.push(bytes as u32);
            return Ok(Self { data, offsets, filter });
        }
        let mut batch = Self {
            data: Vec::with_capacity(bytes),
            offsets: Vec::with_capacity(n + 1),
            filter: vec![0; words],
        };
        for (k, v) in rows {
            let (i, mask) = fingerprint(&k);
            batch.filter[i % words] |= mask;
            batch.offsets.push(batch.data.len() as u32);
            write_u32(&mut batch.data, k.len() as u32);
            batch.data.extend_from_slice(&k);
            batch.data.extend_from_slice(&v);
        }
        batch.offsets.push(bytes as u32);
        Ok(batch)
    }
    pub(super) fn charge(&self) -> usize {
        self.data.capacity() + 4 * self.offsets.capacity() + 8 * self.filter.capacity()
    }
    pub(super) fn len(&self) -> usize {
        self.offsets.len() - 1
    }
    fn row(&self, i: usize) -> (&[u8], &[u8]) {
        let entry = &self.data[self.offsets[i] as usize..self.offsets[i + 1] as usize];
        let n = u32::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
        entry[4..].split_at(n)
    }
    fn lower(&self, k: &[u8]) -> usize {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.row(mid).0 < k {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        lo
    }
    #[cfg(test)]
    fn get(&self, k: &[u8]) -> Option<&[u8]> {
        self.probe(k, fingerprint(k))
    }
    fn probe(&self, k: &[u8], (i, mask): (usize, u64)) -> Option<&[u8]> {
        if self.filter[i % self.filter.len()] & mask != mask {
            return None;
        }
        let pos = self.lower(k);
        if pos == self.len() {
            return None;
        }
        let (found, v) = self.row(pos);
        (found == k).then_some(v)
    }
    pub(super) fn range(&self, k: &[u8]) -> Range<'_> {
        Range {
            batch: self,
            pos: self.lower(k),
        }
    }
}
pub(super) struct Range<'a> {
    batch: &'a Batch,
    pos: usize,
}
impl<'a> Iterator for Range<'a> {
    type Item = (Vec<u8>, Vec<u8>);
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.batch.len() {
            return None;
        }
        let i = self.pos;
        self.pos += 1;
        let (k, v) = self.batch.row(i);
        Some((k.to_vec(), v.to_vec()))
    }
}
pub(super) struct Merge<'a> {
    batches: &'a [Arc<Batch>],
    heap: BinaryHeap<Head<'a>>,
}
impl<'a> Merge<'a> {
    pub(super) fn new(batches: &'a [Arc<Batch>]) -> Self {
        let heap = batches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.len() > 0)
            .map(|(i, b)| Reverse((b.row(0).0, i, 0)))
            .collect();
        Self { batches, heap }
    }
    pub(super) fn read(&mut self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let Some(&Reverse((key, _, _))) = self.heap.peek() else {
            return Ok(None);
        };
        let mut value: Option<Vec<u8>> = None;
        while self.heap.peek().is_some_and(|Reverse((k, _, _))| *k == key) {
            let Reverse((_, i, j)) = self.heap.pop().ok_or_else(bad)?;
            let b = &self.batches[i];
            let v = b.row(j).1;
            value = Some(match value {
                Some(old) if key.first() == Some(&b'c') => counter::combine(&old, v)?,
                _ => v.to_vec(),
            });
            if j + 1 < b.len() {
                self.heap.push(Reverse((b.row(j + 1).0, i, j + 1)))
            }
        }
        Ok(Some((key.to_vec(), value.ok_or_else(bad)?)))
    }
}
#[test]
fn packed_order_resets_and_negative_lookups() -> Result<()> {
    let mut parts = vec![];
    let id = id_key(b'c', 42);
    for i in 0..MAX {
        let mut rows = Rows::new();
        rows.insert(
            id.clone(),
            if i == 0 || i == 17 {
                Counts { physical: 1, live: 1 }.encode()
            } else {
                counter::delta(1, 1)
            },
        );
        rows.insert(b"keep".to_vec(), vec![i as u8]);
        rows.insert(b"tomb".to_vec(), if i == MAX - 1 { vec![] } else { vec![1] });
        for j in 0u64..128 {
            rows.insert(doc_key(j * 2), j.to_be_bytes().to_vec());
        }
        let b = Arc::new(Batch::pack(rows, 16 << 20)?);
        for j in 0u64..128 {
            assert_eq!(b.get(&doc_key(j * 2)), Some(&j.to_be_bytes()[..]));
            assert!(b.get(&doc_key(j * 2 + 1)).is_none());
        }
        parts.push(b);
    }
    let mut merge = Merge::new(&parts);
    let mut oracle = Rows::new();
    while let Some((k, v)) = merge.read()? {
        assert!(oracle.insert(k, v).is_none());
    }
    assert_eq!(oracle[&id], Counts { physical: 15, live: 1 }.encode());
    assert_eq!(oracle[&b"keep"[..]], vec![31]);
    assert!(oracle[&b"tomb"[..]].is_empty());
    assert!(Batch::pack(oracle, 10).is_err());
    Ok(())
}

// The filter position depends on the batch size, but the hash does not.
// Share it across both logical tables and stop at the newest matching row.
pub(super) fn values<'a>(batches: &'a [Arc<Batch>], key: &'a [u8]) -> impl Iterator<Item = Vec<u8>> + 'a {
    #[cfg(test)]
    let mut timer = Instant::now();
    let hash = if batches.is_empty() { (0, 0) } else { fingerprint(key) };
    let mut it = batches
        .iter()
        .rev()
        .filter_map(move |b| b.probe(key, hash).map(<[u8]>::to_vec));
    std::iter::from_fn(move || {
        let v = it.next();
        #[cfg(test)]
        {
            pipeline::add(4, timer.elapsed().as_nanos() as u64);
            timer = Instant::now();
        }
        v
    })
}

// The output bit order follows mem (oldest to newest). Readers pin a
// generation through Arc. Only the writer shifts bits on retirement.
#[derive(Clone)]
pub(super) struct Transposed(Box<[u64]>);
fn positions(k: &[u8]) -> [usize; 4] {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    k.hash(&mut h);
    let x = h.finish();
    [0, 16, 32, 48].map(|n| ((x >> n) & 65535u64) as usize)
}
impl Transposed {
    pub(super) fn new() -> Self {
        Self(vec![0; 65536].into_boxed_slice())
    }
    pub(super) fn insert(&mut self, i: usize, b: &Batch) {
        let bit = 1u64 << i;
        for j in 0..b.len() {
            let k = b.row(j).0;
            if matches!(k.first(), Some(b'k' | b'd' | b's')) {
                for p in positions(k) {
                    self.0[p] |= bit
                }
            }
        }
    }
    pub(super) fn retire(&mut self, n: usize) {
        for v in &mut self.0 {
            *v = v.checked_shr(n as u32).unwrap_or_default()
        }
    }
    pub(super) fn latest(&self, mem: &[Arc<Batch>], k: &[u8]) -> Option<Vec<u8>> {
        let [a, b, c, d] = positions(k);
        let mut mask = self.0[a] & self.0[b] & self.0[c] & self.0[d];
        #[cfg(test)]
        pipeline::measure(|s| {
            s.mask_probes += 1;
            s.candidates += mask.count_ones() as u64;
        });
        while mask != 0 {
            let i = 63 - mask.leading_zeros() as usize;
            mask ^= 1u64 << i;
            let slice = &mem[i];
            let j = slice.lower(k);
            if j < slice.len() {
                let (key, value) = slice.row(j);
                if key == k {
                    return Some(value.to_vec());
                }
            }
        }
        None
    }
}
#[test]
fn transposed_snapshot_and_slot_order() -> Result<()> {
    let mut t = Arc::new(Transposed::new());
    let mut m = vec![];
    for i in 0..64u8 {
        let b = Arc::new(Batch::pack(
            Rows::from([
                (vec![b'k', i], vec![i]),
                (vec![b'd'], if i == 63 { vec![] } else { vec![i] }),
            ]),
            4096,
        )?);
        Arc::make_mut(&mut t).insert(m.len(), &b);
        m.push(b);
    }
    let old = t.clone();
    let pin = m.clone();
    assert_eq!(old.latest(&m, b"d"), Some(vec![]));
    Arc::make_mut(&mut t).retire(32);
    m.drain(..32);
    for i in 0..64u8 {
        let k = [b'k', i];
        assert_eq!(old.latest(&pin, &k), Some(vec![i]));
        assert_eq!(t.latest(&m, &k), values(&m, &k).next());
    }
    Arc::make_mut(&mut t).0.fill(u64::MAX >> 32);
    assert_eq!(t.latest(&m, b"knone"), None);
    Ok(())
}

#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn pack16_matches_serial() -> Result<()> {
    let rows: Rows = (0u64..1031)
        .map(|i| (i.to_be_bytes().to_vec(), vec![21; (i % 67) as usize]))
        .collect();
    let reference = Batch::pack(rows.clone(), 1 << 20)?;
    for mode in [17, 18] {
        MODE4212.set(mode);
        let actual = Batch::pack(rows.clone(), 1 << 20)?;
        assert_eq!(actual.data, reference.data);
        assert_eq!(actual.offsets, reference.offsets);
        assert_eq!(actual.filter, reference.filter);
    }
    MODE4212.set(0);
    Ok(())
}
