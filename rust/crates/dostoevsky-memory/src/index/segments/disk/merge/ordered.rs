//! Reassign local IDs in global (key, revision_id) order. The two
//! catalogue passes avoid staging a second copy of the entire catalogue.
use super::{spill::Table, *};
use std::{cmp::Reverse, collections::BinaryHeap};
struct Leaf<'a> {
    run: &'a Run,
    id: u32,
    end: u32,
    raw: Vec<u8>,
    seq: Option<(Input<'a>, Input<'a>)>,
}
type Heap = BinaryHeap<Reverse<(String, Vec<u8>, usize)>>;
impl Leaf<'_> {
    fn advance(&mut self, idx: usize, q: &mut Heap) -> Result<()> {
        if self.id == self.end {
            return Ok(());
        }
        if let Some((dir, data)) = &mut self.seq {
            let next = dir.word()?;
            if next < data.pos || next > self.run.len {
                return Err(bad());
            }
            self.raw.resize(next - data.pos, 0);
            data.read(&mut self.raw)?;
        } else {
            self.raw = self.run.entry(self.run.buckets + 1 + self.id as usize)?;
        }
        let mut c = Cursor::new(&self.raw);
        number(&mut c)?;
        let mut stem = string(&mut c)?.into_bytes();
        let slash = stem.iter().rposition(|b| *b == b'/').ok_or_else(bad)?;
        let key = String::from_utf8(stem[..slash].to_vec()).map_err(|_| bad())?;
        // Binary digest comparison is equivalent to lower-case, fixed-width hex.
        stem.push(b'/');
        stem.extend(c.take(32).ok_or_else(bad)?);
        q.push(Reverse((key, stem, idx)));
        Ok(())
    }
}
fn catalogue(parts: &[Arc<Run>], mut emit: impl FnMut(usize, u32, &[u8]) -> Result<()>) -> Result<()> {
    let mut leaves = vec![];
    let mut q = Heap::new();
    for r in parts {
        let mut id = 0;
        for &(end, _) in &r.groups {
            let seq = if r.groups.len() == 1 {
                let mut dir = Input::new(r, r.width() * (r.buckets + 1));
                let pos = dir.word()?;
                Some((dir, Input::new(r, pos)))
            } else {
                None
            };
            let mut l = Leaf {
                run: r,
                id,
                end,
                raw: vec![],
                seq,
            };
            l.advance(leaves.len(), &mut q)?;
            leaves.push(l);
            id = end;
        }
    }
    let mut rank = 0;
    while let Some(Reverse((_, _, i))) = q.pop() {
        let l = &mut leaves[i];
        let old = (l.run.start - parts[0].start) as usize + l.id as usize;
        emit(old, rank, &l.raw)?;
        l.id += 1;
        rank += 1;
        l.advance(i, &mut q)?;
    }
    Ok(())
}
#[derive(Default)]
struct Ids {
    small: Vec<u32>,
    dense: Option<Table>,
}
impl Ids {
    fn add(&mut self, root: &Path, start: u64, n: usize, id: u32) -> Result<()> {
        if self.small.len() == 65536 {
            let mut t = Table::new(root, &format!("dense-{start}.tmp"), n.div_ceil(32))?;
            for old in self.small.drain(..) {
                t.set(old as usize)?;
            }
            self.dense = Some(t);
        }
        if let Some(t) = &mut self.dense {
            t.set(id as usize)?
        } else {
            self.small.push(id)
        }
        Ok(())
    }
    fn emit(&mut self, n: usize, mut visit: impl FnMut(&[u32]) -> Result<()>) -> Result<()> {
        if let Some(t) = &mut self.dense {
            for i in 0..n.div_ceil(32) {
                let mut w = t.get(i)?;
                while w != 0 {
                    self.small.push((i * 32) as u32 + w.trailing_zeros());
                    w &= w - 1;
                    if self.small.len() == 256 {
                        visit(&self.small)?;
                        self.small.clear()
                    }
                }
            }
        } else {
            self.small.sort_unstable();
        }
        for chunk in self.small.chunks(256) {
            visit(chunk)?
        }
        Ok(())
    }
}
fn entry(key: &[u8], body: &[u8], out: &mut Output, pace: &mut Pace, header: &mut Vec<u8>) -> Result<()> {
    header.clear();
    var(header, key.len() as u64);
    header.extend(key);
    var(header, body.len() as u64);
    out.write(header, pace)?;
    out.write(body, pace)
}
pub(super) fn write(
    root: &Path,
    parts: &[Arc<Run>],
    inputs: &mut [Source],
    dir: &mut Output,
    out: &mut Output,
    pace: &mut Pace,
) -> Result<()> {
    let start = parts[0].start;
    let count = (parts.last().unwrap().end - start) as usize;
    let n = parts.iter().map(|p| p.buckets).sum::<usize>();
    let mut map = Table::new(root, &format!("rank-{start}.tmp"), count)?;
    catalogue(parts, |old, new, _| map.put(old, new))?;
    let mut slot = 0;
    let mut raw = vec![];
    let mut header = vec![];
    let mut payload = vec![];
    let mut terms = BTreeMap::<Vec<u8>, Ids>::new();
    while let Some(hash) = inputs.iter().filter(|s| !s.key.is_empty()).map(|s| s.hash).min() {
        let at = ((hash as u64 * n as u64) >> 32) as usize;
        while slot <= at {
            dir.word(out.pos, pace)?;
            slot += 1;
        }
        for s in inputs.iter_mut() {
            while !s.key.is_empty() && s.hash == hash {
                raw.resize(s.size, 0);
                s.data.read(&mut raw)?;
                if s.key[0] == 0 {
                    entry(&s.key, &raw, out, pace, &mut header)?;
                } else {
                    let mut c = Cursor::new(&raw);
                    let mut id = 0u64;
                    let mut hints = false;
                    let ids = if let Some(ids) = terms.get_mut(&s.key) {
                        ids
                    } else {
                        terms.entry(s.key.clone()).or_default()
                    };
                    while c.pos < raw.len() {
                        let first = c.pos == 0;
                        let mut delta = number(&mut c)?;
                        if first && s.data.r.wide {
                            hints = delta & 1 != 0;
                            delta >>= 1
                        }
                        if hints {
                            let len = number(&mut c)? as usize;
                            c.take(len).ok_or_else(bad)?;
                            for _ in 0..4 {
                                number(&mut c)?;
                            }
                        }
                        id = id.checked_add(delta).ok_or_else(bad)?;
                        if id >= s.data.r.end - s.data.r.start {
                            return Err(bad());
                        }
                        ids.add(root, start, count, map.get(id as usize + s.base as usize)?)?;
                    }
                }
                s.next()?;
            }
        }
        while let Some((k, mut ids)) = terms.pop_first() {
            ids.emit(count, |chunk| {
                payload.clear();
                let mut prev = 0;
                for (i, &id) in chunk.iter().enumerate() {
                    let delta = u64::from(id - prev);
                    var(&mut payload, if i == 0 { delta * 2 } else { delta });
                    prev = id;
                }
                entry(&k, &payload, out, pace, &mut header)
            })?;
        }
    }
    while slot <= n {
        dir.word(out.pos, pace)?;
        slot += 1
    }
    drop(map);
    catalogue(parts, |_, _, bytes| {
        dir.word(out.pos, pace)?;
        out.write(bytes, pace)
    })
}

#[test]
fn very_frequent_term_keeps_global_rank() {
    let root = std::env::temp_dir();
    let mut ids = Ids::default();
    for i in (0..70000u32).rev() {
        ids.add(&root, 88, 70000, i).unwrap()
    }
    let mut expected = 0;
    ids.emit(70000, |chunk| {
        assert!(chunk.len() <= 256);
        for &id in chunk {
            assert_eq!(id, expected);
            expected += 1;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(expected, 70000);
}
