//! Mirrors `cap.go`.
//!
//! The journal and the in-memory index grow with the history that is kept, and opening replays all of it. A size
//! cap bounds all three: when the journal is at its cap, publishing is refused until retention has made room (or
//! the cap is raised).
//!
//! Consumer commits are allowed a further reserve, because retention can only remove what every group has
//! committed past: refusing commits as soon as publishes are refused would leave no way to make room.

use crate::errors::Result;
use crate::node::{closed, invalid, Inner, Node};

/// The least room kept for commits above the cap (a commit's state may be up to `MAX_VALUE`).
const MIN_COMMIT_RESERVE: i64 = 4 << 20;

impl Node {
    /// Bounds the journal: publishing fails with the journal-full error rather than let it exceed `max_bytes`,
    /// and commits rather than let it exceed `max_bytes` plus a reserve of an eighth of it, at least 4 MiB. Zero,
    /// the default, is no cap. The cap belongs to this node, not to the directory: set it after every open. Go's
    /// `SetJournalCap`.
    pub fn set_journal_cap(&self, max_bytes: i64) -> Result<()> {
        if max_bytes < 0 {
            return Err(invalid());
        }
        let mut n = self.write_lock();
        if n.closed {
            return Err(closed());
        }
        n.max_bytes = max_bytes;
        Ok(())
    }

    /// Physical journal bytes, including checkpoints in segmented stores. Derived indexes, lock files and
    /// directory metadata are excluded. Go's `JournalSize`. Of an active segment made at its full length (version
    /// 4) it counts the data written, not the zeros and marks beyond it: the cap is on what the store holds.
    pub fn journal_size(&self) -> i64 {
        let n = self.read_lock();
        if let Some(log) = n.seg() {
            return log.bytes;
        }
        n.j.as_ref().map_or(n.closed_size, |j| j.end())
    }
}

impl Inner {
    /// Where commits stop; zero when there is no cap. Go's `commitCeiling`.
    pub(crate) fn commit_ceiling(&self) -> i64 {
        if self.max_bytes == 0 {
            return 0;
        }
        let reserve = (self.max_bytes / 8).max(MIN_COMMIT_RESERVE);
        // An overflowed ceiling would be negative, which means none.
        self.max_bytes.checked_add(reserve).unwrap_or(i64::MAX)
    }
}
