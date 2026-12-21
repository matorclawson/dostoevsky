//! A byte tape plus a permutation of row offsets. Equal posting keys
//! concatenate in insertion order. Other keys take the last image.
use super::*;
struct Slot {
    prefix: u64,
    start: usize,
    key_end: usize,
    end: usize,
}
#[derive(Default)]
pub(super) struct Tape {
    bytes: Vec<u8>,
    slots: Vec<Slot>,
    documents: HashMap<Vec<u8>, usize>,
    cluster: bool,
}
impl Tape {
    pub(super) fn prepare(&mut self, n: usize, cluster: bool) {
        self.slots.reserve(n.saturating_mul(7));
        self.bytes.reserve(n.saturating_mul(300));
        self.cluster = cluster;
    }
    fn push(&mut self, k: &[u8], v: &[u8]) {
        let mut prefix = [0; 8];
        let n = k.len().min(8);
        prefix[..n].copy_from_slice(&k[..n]);
        let start = self.bytes.len();
        self.bytes.extend(k);
        let key_end = self.bytes.len();
        self.bytes.extend(v);
        self.slots.push(Slot {
            prefix: u64::from_be_bytes(prefix),
            start,
            key_end,
            end: self.bytes.len(),
        })
    }
    pub(super) fn insert(&mut self, k: Vec<u8>, v: Vec<u8>) -> Option<Vec<u8>> {
        let prev = if self.cluster && k.first() == Some(&b'd') {
            self.documents.insert(k.clone(), self.slots.len()).map(|i| {
                let s = &self.slots[i];
                self.bytes[s.key_end..s.end].to_vec()
            })
        } else {
            None
        };
        self.push(&k, &v);
        prev
    }
    pub(super) fn post(&mut self, k: &[u8], off: u64) {
        self.push(k, &off.to_le_bytes())
    }
    pub(super) fn rows(self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut rows = vec![];
        self.visit(|k, v| rows.push((k.to_vec(), v.to_vec())));
        rows
    }
    pub(super) fn visit(mut self, mut emit: impl FnMut(&[u8], &[u8])) {
        #[cfg(test)]
        let start = Instant::now();
        let data = &self.bytes;
        let key = |s: &Slot| &data[s.start..s.key_end];
        self.slots.sort_unstable_by(|a, b| {
            a.prefix
                .cmp(&b.prefix)
                .then_with(|| key(a).cmp(key(b)))
                .then_with(|| a.start.cmp(&b.start))
        });
        #[cfg(test)]
        pipeline::add(6, start.elapsed().as_nanos() as u64);
        let mut v = Vec::new();
        let mut index = 0;
        while index < self.slots.len() {
            let first = &self.slots[index];
            let k = key(first);
            let mut stop = index + 1;
            while stop < self.slots.len() && key(&self.slots[stop]) == k {
                stop += 1
            }
            v.clear();
            if matches!(k.first(), Some(b'p' | b'q')) {
                v.reserve(8 * (stop - index));
                for s in &self.slots[index..stop] {
                    v.extend(&data[s.key_end..s.end]);
                }
            } else {
                let s = &self.slots[stop - 1];
                v.extend(&data[s.key_end..s.end]);
            }
            emit(k, &v);
            index = stop;
        }
    }
}
#[test]
fn prefix_ties_zeroes_and_replacement() {
    let mut t = Tape::default();
    for k in [b"abcdefghb".as_slice(), b"abcdefgh", b"abcdefgh\0", b"abcdefghb"] {
        t.insert(k.to_vec(), vec![t.slots.len() as u8]);
    }
    t.post(b"qtest", 7);
    t.post(b"qtest", 9);
    let r = t.rows();
    assert_eq!(r.len(), 4);
    assert_eq!(r[0].1, [1]);
    assert_eq!(r[1].1, [2]);
    assert_eq!(r[2].1, [3]);
    assert_eq!(r[3].1, [7u64.to_le_bytes(), 9u64.to_le_bytes()].concat());
}
