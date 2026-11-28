//! Mirrors `sync_linux.go`, `sync_other.go` and `syncDir` of `backup.go`: the three ways the engine makes bytes
//! durable.

use crate::seam;
use std::fs::File;
use std::io;
use std::path::Path;

/// Why a directory could not be synced: a test's point, or the system.
#[derive(Debug)]
pub enum SyncDirError {
    Injected(seam::Injected),
    Io(io::Error),
}

impl std::fmt::Display for SyncDirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncDirError::Injected(e) => e.fmt(f),
            SyncDirError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SyncDirError {}

/// A full sync: the file's data, its size and its metadata. Go's `syncFile`.
pub fn sync_file(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// A sync of the file's data, for a journal whose size and metadata an earlier full sync has already made
/// durable. Go's `syncJournalData`: `fdatasync` on Linux, repeated when a signal interrupts it, and a full sync
/// where the system does not have it; a full sync everywhere else.
pub fn sync_journal_data(file: &File) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        const ENOSYS: i32 = 38;
        const EOPNOTSUPP: i32 = 95;
        // The standard library's `sync_data` is fdatasync and repeats it after EINTR.
        match file.sync_data() {
            Err(e) if matches!(e.raw_os_error(), Some(ENOSYS | EOPNOTSUPP)) => file.sync_all(),
            other => other,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        file.sync_all()
    }
}

/// Syncs a directory, so that the entries in it survive a crash of the host. Go's `syncDir`; the point `dirsync`
/// comes first.
pub fn sync_dir(path: &Path) -> Result<(), SyncDirError> {
    seam::at("dirsync").map_err(SyncDirError::Injected)?;
    File::open(path).and_then(|d| d.sync_all()).map_err(SyncDirError::Io)
}
