//! Mirrors `publish_batch.go`. The batch itself is written by the node's `publish_batch_locked`, beside the rest
//! of what holds the node's lock.

use crate::errors::Result;
use crate::node::{invalid, limit, Context, Message, Node, Record};

/// Addresses a single message in a local owner batch. Go's `Publication`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publication {
    pub topic: String,
    pub message: Message,
}

impl Node {
    /// Amortizes the sync over an explicit burst, preserving input order. A write failure or a crash can leave
    /// some of the batch. Usually that is a prefix, but a crash with out-of-order page writeback can also end in
    /// a checksum error on reopen, which stops recovery. Retry with stable IDs after recovery succeeds. Go's
    /// `PublishBatch`.
    pub fn publish_batch(&self, ctx: &Context, items: &[Publication]) -> Result<Vec<Record>> {
        if items.is_empty() {
            return Err(invalid());
        }
        if items.len() > 1024 {
            return Err(limit());
        }
        self.write_lock().publish_batch_locked(ctx, items)
    }
}
