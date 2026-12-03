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

/// Closes a file and reports whether the system accepted the close, which dropping a `File` does not. Go's
/// `File.Close`, whose error names the operation and the path: `close store/segments/RANGE.tmp: input/output
/// error`. The descriptor is gone either way.
pub fn close_file(file: File, path: &Path) -> io::Result<()> {
    use std::os::fd::IntoRawFd;
    extern "C" {
        fn close(fd: i32) -> i32;
    }
    // SAFETY: the descriptor was the file's own and nothing else holds it; it is closed once, here.
    if unsafe { close(file.into_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(named("close", path, io::Error::last_os_error()))
    }
}

/// What Go does with a file it has written: closes it whatever the writing gave. `done` is what the steps before
/// gave. Where Go keeps the first error (`if err == nil { err = closeErr }`) `join` is false; where it joins the
/// two (`errors.Join`) it is true, and both are reported, one to a line.
pub fn closing(done: io::Result<()>, file: File, path: &Path, join: bool) -> io::Result<()> {
    match (done, close_file(file, path)) {
        (Ok(()), closed) => closed,
        (Err(e), Ok(())) => Err(e),
        (Err(e), Err(_)) if !join => Err(e),
        (Err(e), Err(c)) => Err(io::Error::new(
            e.kind(),
            format!("{}\n{c}", crate::errors::go_io_text(&e)),
        )),
    }
}

/// Syncs a directory, so that the entries in it survive a crash of the host. Go's `syncDir`; the point `dirsync`
/// comes first.
pub fn sync_dir(path: &Path) -> Result<(), SyncDirError> {
    seam::at("dirsync").map_err(SyncDirError::Injected)?;
    // Go joins the error of the sync and the error of the directory's close.
    File::open(path)
        .map_err(|e| named("open", path, e))
        .and_then(|d| closing(sync_file(&d, path), d, path, true))
        .map_err(SyncDirError::Io)
}

#[cfg(test)]
mod naming {
    use super::*;
    use std::os::fd::FromRawFd;

    /// A file over a descriptor number no process has, so that every call on it fails the same way.
    fn unopened() -> File {
        // SAFETY: the number is above any descriptor limit, so it names no descriptor of this process, and the
        // file is handed to `close_file` or forgotten, never dropped.
        unsafe { File::from_raw_fd(0x3fff_fff0) }
    }

    #[test]
    fn a_failed_sync_or_close_names_the_step_and_the_path() {
        let path = Path::new("store/segments/RANGE.tmp");
        let file = unopened();
        let synced = sync_file(&file, path).unwrap_err();
        assert_eq!(synced.to_string(), "sync store/segments/RANGE.tmp: bad file descriptor");
        let closed = close_file(file, path).unwrap_err();
        assert_eq!(
            closed.to_string(),
            "close store/segments/RANGE.tmp: bad file descriptor"
        );
    }

    #[test]
    fn a_close_is_reported_after_what_came_before_it() {
        let path = Path::new("p");
        let earlier = || Err(io::Error::other("earlier"));
        // Nothing failed before: the close's error is the result.
        let alone = closing(Ok(()), unopened(), path, false).unwrap_err();
        assert_eq!(alone.to_string(), "close p: bad file descriptor");
        // Go's `if err == nil { err = closeErr }` keeps the first.
        assert_eq!(
            closing(earlier(), unopened(), path, false).unwrap_err().to_string(),
            "earlier"
        );
        // Go's `errors.Join` reports both, one to a line.
        let both = closing(earlier(), unopened(), path, true).unwrap_err();
        assert_eq!(both.to_string(), "earlier\nclose p: bad file descriptor");
    }
}
