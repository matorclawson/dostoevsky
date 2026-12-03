//! Mirrors `sync_linux.go`, `sync_other.go` and `syncDir` of `backup.go`: the three ways the engine makes bytes
//! durable.

use crate::errors::named;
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

/// A full sync: the file's data, its size and its metadata. Go's `syncFile`, which is `File.Sync`: its error names
/// the operation and the path the file was opened by, `sync store/journal.v1: input/output error`.
pub fn sync_file(file: &File, path: &Path) -> io::Result<()> {
    file.sync_all().map_err(|e| named("sync", path, e))
}

/// A sync of the file's data, for a journal whose size and metadata an earlier full sync has already made
/// durable. Go's `syncJournalData`: `fdatasync` on Linux, repeated when a signal interrupts it, and a full sync
/// where the system does not have it; a full sync everywhere else. The error of `fdatasync` is the system's alone,
/// as Go returns it from the system call; a full sync's names the operation and the path.
pub fn sync_journal_data(file: &File, path: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        const ENOSYS: i32 = 38;
        const EOPNOTSUPP: i32 = 95;
        // The standard library's `sync_data` is fdatasync and repeats it after EINTR.
        match file.sync_data() {
            Err(e) if matches!(e.raw_os_error(), Some(ENOSYS | EOPNOTSUPP)) => sync_file(file, path),
            other => other,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        sync_file(file, path)
    }
}

/// Syncs a directory, so that the entries in it survive a crash of the host. Go's `syncDir`; the point `dirsync`
/// comes first.
pub fn sync_dir(path: &Path) -> Result<(), SyncDirError> {
    seam::at("dirsync").map_err(SyncDirError::Injected)?;
    File::open(path)
        .map_err(|e| named("open", path, e))
        .and_then(|d| sync_file(&d, path))
        .map_err(SyncDirError::Io)
}

#[cfg(test)]
mod naming {
    use super::*;
    use std::os::fd::FromRawFd;

    #[test]
    fn a_failed_sync_names_the_step_and_the_path() {
        // A file over a descriptor number no process has, so that the sync fails.
        // SAFETY: the number is above any descriptor limit, so it names no descriptor of this process, and the
        // file is forgotten, never dropped.
        let file = unsafe { File::from_raw_fd(0x3fff_fff0) };
        let synced = sync_file(&file, Path::new("store/segments/RANGE.tmp")).unwrap_err();
        assert_eq!(synced.to_string(), "sync store/segments/RANGE.tmp: bad file descriptor");
        std::mem::forget(file);
    }
}
