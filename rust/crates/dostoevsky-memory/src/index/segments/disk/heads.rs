//! One lazy ordered cursor per sealed run. Keep the raw byte cursor and
//! a single candidate. Never materialize the remainder of a common term.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};
struct Head<'a> {
    r: &'a Run,
    at: usize,
    end: usize,
    term: &'a [u8],
    data: Vec<u8>,
    pos: usize,
    id: u64,
    inline: bool,
    hit: Option<SearchHit>,
}
impl<'a> Head<'a> {
    fn open(r: &'a Run, term: &'a [u8]) -> Result<Self> {
        let span = r.read(r.width() * bucket(term, r.buckets), r.width() * 2)?;
        let mut c = Cursor::new(&span);
        let at = r.address(&mut c)?;
        let end = r.address(&mut c)?;
        if end < at || end > r.len {
            return Err(bad());
        }
        Ok(Self {
            r,
            at,
            end,
            term,
            data: vec![],
            pos: 0,
            id: 0,
            inline: false,
            hit: None,
        })
    }
    fn next(&mut self, ctx: &Context, prefix: &str) -> Result<Option<(String, String)>> {
        loop {
            ctx.err()?;
            if self.pos == self.data.len() {
                if self.at == self.end {
                    return Ok(None);
                }
                let b = self.r.read(self.at, (self.end - self.at).min(20 + self.term.len()))?;
                let n = number(&mut Cursor::new(&b))? as usize;
                let h = if n <= self.term.len() {
                    b
                } else {
                    self.r
                        .read(self.at, (self.end - self.at).min(n.checked_add(20).ok_or_else(bad)?))?
                };
                let mut c = Cursor::new(&h);
                number(&mut c)?;
                let key = c.take(n).ok_or_else(bad)?;
                let len = number(&mut c)? as usize;
                self.at += c.pos;
                if len == 0 || len > self.end - self.at {
                    return Err(bad());
                }
                self.at += len;
                if key != self.term {
                    continue;
                }
                self.data = self.r.read(self.at - len, len)?;
                self.pos = 0;
                self.id = 0;
                self.inline = false;
            }
            let mut c = Cursor::new(&self.data[self.pos..]);
            let mut delta = number(&mut c)?;
            if self.pos == 0 && self.r.wide {
                self.inline = delta & 1 == 1;
                delta >>= 1
            }
            self.id = self.id.checked_add(delta).ok_or_else(bad)?;
            let id = u32::try_from(self.id).map_err(|_| bad())?;
            let h = if self.inline {
                let hint = Hint {
                    key: string(&mut c)?,
                    offset: number(&mut c)?,
                    order: number(&mut c)?,
                    at: number(&mut c)? as usize,
                    len: number(&mut c)? as usize,
                };
                self.r.resolve(id, &hint)?
            } else {
                self.r.doc(id)?.0
            };
            self.pos += c.pos;
            if matches_prefix(&h.key, prefix) {
                let rank = (h.key.clone(), h.revision_id.clone());
                self.hit = Some(h);
                return Ok(Some(rank));
            }
        }
    }
}
pub(in crate::index::segments) fn select(
    v: &View,
    ctx: &Context,
    term: &[u8],
    prefix: &str,
    k: usize,
) -> Result<LivePage> {
    let mut cursors = vec![];
    let mut heads = vec![];
    let mut results = vec![];
    if k > 0 {
        for r in &v.runs {
            let mut cursor = Head::open(r, term)?;
            if let Some(rank) = cursor.next(ctx, prefix)? {
                heads.push(Reverse((rank, cursors.len())));
                cursors.push(cursor);
            }
        }
        let mut heap = BinaryHeap::from(heads);
        while let Some(Reverse((_, idx))) = heap.pop() {
            let cursor = &mut cursors[idx];
            results.push(cursor.hit.take().ok_or_else(bad)?);
            if results.len() == k {
                break;
            }
            if let Some(rank) = cursor.next(ctx, prefix)? {
                heap.push(Reverse((rank, idx)))
            }
        }
    }
    Ok(LivePage {
        indexed_count: v.cut(),
        snapshot: v.head.token(),
        results,
    })
}
