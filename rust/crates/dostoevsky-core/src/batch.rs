//! Mirrors `batch.go`.

use crate::errors::Result;
use crate::node::{closed, empty, invalid, limit, Context, Inner, Node, Partition, Position, Record};

/// Go's `Limits`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub records: i64,
    pub bytes: i64,
}

/// Go's `Page`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub records: Vec<Record>,
    pub next: i64,
}

/// Go's `BatchReader`.
pub trait BatchReader {
    fn read_batch(&self, ctx: &Context, p: &Partition, start: i64, l: Limits, wait: bool) -> Result<Page>;
}

/// Go's `BatchCheckpointer`.
pub trait BatchCheckpointer {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> Result<Position>;
    fn commit_batch(
        &self,
        ctx: &Context,
        p: &Partition,
        group: &str,
        offset: i64,
        next: i64,
        state: Option<&[u8]>,
    ) -> Result<()>;
}

impl Node {
    /// Bounds the record count and the combined key, ID and value bytes. The limit error on an oversized first
    /// record leaves the cursor available for a larger retry. Go's `ReadBatch`.
    pub fn read_batch(&self, ctx: &Context, p: &Partition, start: i64, mut l: Limits, wait: bool) -> Result<Page> {
        if l.records < 1 || l.bytes < 1 {
            return Err(invalid());
        }
        if self.read_lock().segments.is_some() {
            if wait {
                self.wait_for(ctx, p, start)?;
            }
            ctx.err()?;
            let n = self.read_lock();
            if n.closed {
                return Err(closed());
            }
            let Some(mut log) = n.seg() else {
                return Err(closed());
            };
            return Inner::read_segment_page(&n, &mut log, ctx, p, start, l);
        }
        let mut page = Page {
            records: Vec::new(),
            next: start,
        };
        while (page.records.len() as i64) < l.records {
            let r = match self.read(ctx, p, page.next, wait && page.records.is_empty()) {
                Err(e) if e == empty() && !page.records.is_empty() => break,
                other => other?,
            };
            let size = (r.key.len() + r.id.len() + r.value.get().map_or(0, <[u8]>::len)) as i64;
            if size > l.bytes {
                if page.records.is_empty() {
                    return Err(limit());
                }
                break;
            }
            page.records.push(r);
            page.next += 1;
            l.bytes -= size;
        }
        Ok(page)
    }
}

impl BatchReader for Node {
    fn read_batch(&self, ctx: &Context, p: &Partition, start: i64, l: Limits, wait: bool) -> Result<Page> {
        Node::read_batch(self, ctx, p, start, l, wait)
    }
}

impl BatchCheckpointer for Node {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> Result<Position> {
        Node::position(self, ctx, p, group)
    }
    fn commit_batch(
        &self,
        ctx: &Context,
        p: &Partition,
        group: &str,
        offset: i64,
        next: i64,
        state: Option<&[u8]>,
    ) -> Result<()> {
        Node::commit_batch(self, ctx, p, group, offset, next, state)
    }
}

/// Waits for pages and calls `apply` once for each. The callback owns the transaction that writes its output
/// and advances the expected cursor. On failure restart from the durable cursor. Source cursor values may be
/// sparse. Go's `ConsumePages`.
pub fn consume_pages(
    ctx: &Context,
    r: &dyn BatchReader,
    p: &Partition,
    mut start: i64,
    l: Limits,
    apply: &mut dyn FnMut(&Context, i64, &Page) -> Result<()>,
) -> Result<()> {
    loop {
        ctx.err()?;
        let page = r.read_batch(ctx, p, start, l, true)?;
        if page.next <= start || page.records.is_empty() {
            return Err(invalid());
        }
        apply(ctx, start, &page)?;
        start = page.next;
    }
}
