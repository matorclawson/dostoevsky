//! Offset within the append-only buffer is the version clock. A published
//! cut stores an exclusive byte end. Publishing holds a short write guard,
//! readers copy single values and never hold guards across membership I/O.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{RwLock, RwLockReadGuard};
const EMPTY: u32 = u32::MAX;
const SLOTS: usize = 1 << 18;
const INDEX: usize = 4 * SLOTS;
const MAX: usize = SLOTS * 3 / 4;
const HEADER: usize = 12;
fn hash(k: &[u8]) -> usize {
    let mut h = DefaultHasher::new();
    k.hash(&mut h);
    h.finish() as usize
}
fn posting(k: &[u8]) -> bool {
    matches!(k.first(), Some(b'p' | b'q')) && k.len() >= 17
}
fn route(k: &[u8]) -> &[u8] {
    if posting(k) {
        &k[..k.len() - 16]
    } else {
        k
    }
}
struct Arena {
    bytes: Vec<u8>,
    slots: Vec<u32>,
    used: usize,
    heads: usize,
}
impl Arena {
    fn entry(&self, i: u32) -> (u32, &[u8], &[u8]) {
        let r = &self.bytes[i as usize..];
        let n = |x: usize| u32::from_le_bytes(r[x..x + 4].try_into().unwrap());
        let k = n(4) as usize;
        let v = n(8) as usize;
        (n(0), &r[HEADER..HEADER + k], &r[HEADER + k..HEADER + k + v])
    }
    fn slot(&self, k: &[u8], h: usize) -> usize {
        let mut i = h & (SLOTS - 1);
        while self.slots[i] != EMPTY && route(self.entry(self.slots[i]).1) != k {
            i = (i + 1) & (SLOTS - 1)
        }
        i
    }
    fn visible(&self, i: usize, end: u32) -> u32 {
        let mut off = self.slots[i];
        while off != EMPTY && off >= end {
            off = self.entry(off).0
        }
        off
    }
}
pub(super) struct Batch {
    arena: Arc<RwLock<Arena>>,
    end: u32,
    heads: usize,
}
impl Batch {
    pub(super) fn fits(active: Option<&Self>, rows: &Writes, cap: usize) -> bool {
        let (end, used) = active.map_or((0, 0), |b| (b.end as usize, b.arena.read().unwrap().used));
        // 4 bytes per output head reserved separately for the flush worker.
        used + rows.len() <= MAX
            && INDEX + end + rows.iter().map(|(k, v)| HEADER + k.len() + v.len()).sum::<usize>() <= cap
    }
    pub(super) fn append(active: Option<&Self>, rows: Writes, cap: usize) -> Result<Self> {
        if !Self::fits(active, &rows, cap) {
            return Err(limit());
        }
        let arena = active.map(|a| a.arena.clone()).unwrap_or_else(|| {
            Arc::new(RwLock::new(Arena {
                bytes: Vec::with_capacity(cap - INDEX),
                slots: vec![EMPTY; SLOTS],
                used: 0,
                heads: 0,
            }))
        });
        let mut a = arena.write().unwrap();
        if a.bytes.len() != active.map_or(0, |b| b.end as usize) {
            return Err(bad());
        }
        for (k, mut v) in rows {
            let key = route(&k);
            let slot = a.slot(key, hash(key));
            let prev = a.slots[slot];
            if prev == EMPTY {
                a.used += 1
            } else if k[0] == b'c' && v.len() != 16 {
                v = counter::combine(a.entry(prev).2, &v)?
            }
            if prev == EMPTY || posting(&k) {
                a.heads += 1
            }
            let pos = a.bytes.len() as u32;
            write_u32(&mut a.bytes, prev);
            write_u32(&mut a.bytes, k.len() as u32);
            write_u32(&mut a.bytes, v.len() as u32);
            a.bytes.extend(k);
            a.bytes.extend(v);
            a.slots[slot] = pos;
        }
        let end = a.bytes.len() as u32;
        let heads = a.heads;
        drop(a);
        Ok(Self { arena, end, heads })
    }
    pub(super) fn charge(&self) -> usize {
        INDEX + self.end as usize
    }
    pub(super) fn len(&self) -> usize {
        self.heads
    }
    fn get(&self, k: &[u8], h: usize) -> Option<Vec<u8>> {
        let a = self.arena.read().unwrap();
        let off = a.visible(a.slot(k, h), self.end);
        (off != EMPTY && a.entry(off).1 == k).then(|| a.entry(off).2.to_vec())
    }
    pub(super) fn range(&self, start: &[u8]) -> Range<'_> {
        let a = self.arena.read().unwrap();
        let k = route(start);
        let mut off = a.visible(a.slot(k, hash(k)), self.end);
        let mut ids = vec![];
        while off != EMPTY {
            let (prev, key, _) = a.entry(off);
            if key >= start {
                ids.push(off)
            }
            off = prev
        }
        ids.sort_unstable_by(|i, j| a.entry(*i).1.cmp(a.entry(*j).1));
        Range {
            batch: self,
            ids: ids.into_iter(),
        }
    }
}
pub(super) struct Range<'a> {
    batch: &'a Batch,
    ids: std::vec::IntoIter<u32>,
}
impl Iterator for Range<'_> {
    type Item = (Vec<u8>, Vec<u8>);
    fn next(&mut self) -> Option<Self::Item> {
        let id = self.ids.next()?;
        let a = self.batch.arena.read().unwrap();
        let (_, k, v) = a.entry(id);
        Some((k.to_vec(), v.to_vec()))
    }
}
pub(super) struct Merge<'a> {
    a: RwLockReadGuard<'a, Arena>,
    ids: std::vec::IntoIter<u32>,
}
impl<'a> Merge<'a> {
    pub(super) fn new(table: &'a [Arc<Batch>]) -> Self {
        assert_eq!(table.len(), 1);
        let b = &table[0];
        let a = b.arena.read().unwrap();
        let mut ids = Vec::with_capacity(b.len());
        for i in 0..SLOTS {
            let mut off = a.visible(i, b.end);
            while off != EMPTY {
                ids.push(off);
                let (prev, k, _) = a.entry(off);
                if !posting(k) {
                    break;
                }
                off = prev
            }
        }
        ids.sort_unstable_by(|i, j| a.entry(*i).1.cmp(a.entry(*j).1));
        Self {
            a,
            ids: ids.into_iter(),
        }
    }
    pub(super) fn read(&mut self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        Ok(self.ids.next().map(|i| {
            let (_, k, v) = self.a.entry(i);
            (k.to_vec(), v.to_vec())
        }))
    }
}
pub(super) fn values<'a>(batches: &'a [Arc<Batch>], key: &'a [u8]) -> impl Iterator<Item = Vec<u8>> + 'a {
    let h = hash(key);
    batches.iter().rev().filter_map(move |b| b.get(key, h))
}
#[test]
fn arena_order_resets_and_negative_lookups() -> Result<()> {
    let mut parts: Vec<Arc<Batch>> = vec![];
    const MAX: usize = 32;
    let id = id_key(b'c', 42);
    for i in 0..MAX {
        let mut rows = Writes::new();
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
        let b = Arc::new(Batch::append(parts.last().map(AsRef::as_ref), rows, 16 << 20)?);
        for j in 0u64..128 {
            assert_eq!(
                b.get(&doc_key(j * 2), hash(&doc_key(j * 2))).as_deref(),
                Some(&j.to_be_bytes()[..])
            );
            assert!(b.get(&doc_key(j * 2 + 1), hash(&doc_key(j * 2 + 1))).is_none());
        }
        parts.push(b);
    }
    let mut merge = Merge::new(&parts[31..]);
    let mut oracle = Writes::new();
    while let Some((k, v)) = merge.read()? {
        assert!(oracle.insert(k, v).is_none());
    }
    assert_eq!(oracle[&id], Counts { physical: 15, live: 1 }.encode());
    assert_eq!(oracle[&b"keep"[..]], vec![31]);
    assert!(oracle[&b"tomb"[..]].is_empty());
    assert!(Batch::append(None, oracle, 10).is_err());
    Ok(())
}
