//! Mirrors the parts of `segmented_node.go` that stand on their own: the `RANGE` file, which names the first and
//! last segment a store needs, and the checks for a first initialisation that was abandoned part of the way. The
//! rest of that file is methods of the node (`openSegments`, `segmentBatch`, `segmentCommit`, `segmentRetain`,
//! `readSegmentPage` and the others) and is ported with the node, in row 6.

use crate::seam;
use crate::seglayer::{corrupt_log, scan_segment_core, seg_name, seg_tmp_name, Result, SegError, SegLog};
use crate::sync::{sync_dir, SyncDirError};
use dostoevsky_format::crc32c;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// What the format marker of a segmented store holds. Go's `segmentMarker`.
pub const SEGMENT_MARKER: &str = "DOSTOEVSKY-SEGMENTED-01\n";

/// The content of `RANGE`: the first and last segment IDs and a check. Go's `rangeBytes`.
pub fn range_bytes(first: u64, last: u64) -> [u8; 20] {
    let mut b = [0u8; 20];
    b[..8].copy_from_slice(&first.to_le_bytes());
    b[8..16].copy_from_slice(&last.to_le_bytes());
    let check = crc32c::checksum(&b[..16]);
    b[16..].copy_from_slice(&check.to_le_bytes());
    b
}

/// Up to 21 bytes of `RANGE`: one more than it should hold, so that a longer file shows.
pub fn read_segment_range(dir: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(dir.join("RANGE"))?.take(21).read_to_end(&mut b)?;
    Ok(b)
}

/// Checks `RANGE` and that the two segments it names are there. Go's `checkSegmentRange`.
pub fn check_segment_range(dir: &Path) -> Result<()> {
    let b = read_segment_range(dir).map_err(|e| corrupt_log(format!("segment range: {e}")))?;
    if b.len() != 20 || crc32c::checksum(&b[..16]).to_le_bytes() != b[16..] {
        return Err(corrupt_log("invalid segment range"));
    }
    let first = u64::from_le_bytes(b[..8].try_into().expect("eight bytes"));
    let last = u64::from_le_bytes(b[8..16].try_into().expect("eight bytes"));
    if first == 0 || first > last {
        return Err(corrupt_log(""));
    }
    for id in [first, last] {
        if let Err(e) = std::fs::metadata(dir.join(seg_name(id))) {
            return Err(SegError::Corrupt(crate::seglayer::CorruptLogError {
                segment: id,
                offset: 0,
                reason: format!("required segment unavailable: {e}"),
            }));
        }
    }
    Ok(())
}

/// Writes `RANGE` again unless it already names `first` and the active segment. Go's `ensureSegmentRange`.
pub fn ensure_segment_range(log: &SegLog, first: u64) -> Result<()> {
    let active = log.active.as_ref().ok_or(SegError::NotStarted)?.id;
    if read_segment_range(&log.dir)? == range_bytes(first, active) {
        return Ok(());
    }
    write_segment_range(log, first)
}

/// Writes `RANGE` for `first` and the active segment: a temporary file, synced, then renamed over the old one,
/// with the point `range.publish` between the two, and the directory synced. Go's `writeSegmentRange`.
pub fn write_segment_range(log: &SegLog, first: u64) -> Result<()> {
    let active = log.active.as_ref().ok_or(SegError::NotStarted)?.id;
    let tmp = log.dir.join("RANGE.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&range_bytes(first, active))?;
    file.sync_all()?;
    drop(file);
    seam::at("range.publish").map_err(SegError::Injected)?;
    std::fs::rename(&tmp, log.dir.join("RANGE"))?;
    sync(&log.dir)
}

fn sync(dir: &Path) -> Result<()> {
    sync_dir(dir).map_err(|e| match e {
        SyncDirError::Injected(e) => SegError::Injected(e),
        SyncDirError::Io(e) => SegError::Io(e),
    })
}

/// Whether `b`, the bytes of a format marker, is a beginning of the segment marker and not all of it, in a
/// directory that has a `segments` entry: the marker was being written when the process died. Go's
/// `partialMarker`.
pub fn partial_marker(dir: &Path, b: &[u8]) -> bool {
    if b.is_empty() || b.len() >= SEGMENT_MARKER.len() || b != &SEGMENT_MARKER.as_bytes()[..b.len()] {
        return false;
    }
    std::fs::symlink_metadata(dir.join("segments")).is_ok()
}

/// Undoes a first initialisation that was abandoned: empties the marker, then removes the segment directory
/// `path` inside `dir`, syncing at each step so that a crash in the middle leaves a state this can undo again.
/// Go's `clearAbandonedInit`.
pub fn clear_abandoned_init(marker: &File, dir: &Path, path: &Path) -> Result<()> {
    marker.set_len(0)?;
    marker.sync_all()?;
    match std::fs::remove_file(path.join("RANGE")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    sync(path)?;
    match std::fs::remove_dir_all(path) {
        // Go's RemoveAll does not mind a directory that is already gone.
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    sync(dir)
}

/// Whether the segment directory `path` holds nothing but a first initialisation that never completed: at most
/// segment 1, `RANGE` and their temporary files, all regular files; a `RANGE` only together with segment 1 and
/// naming exactly it; and a segment 1 that is a whole start checkpoint of an empty state and nothing after it.
/// Go's `abandonedFirstInit`.
pub fn abandoned_first_init(path: &Path) -> Result<bool> {
    let (mut first, mut ranged) = (false, false);
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        match name.to_str() {
            Some(name) if name == seg_name(1) => first = true,
            Some("RANGE") => ranged = true,
            Some(name) if name == seg_tmp_name(1) || name == "RANGE.tmp" => {}
            _ => return Ok(false),
        }
        if !entry.file_type()?.is_file() {
            return Ok(false);
        }
    }
    if ranged {
        let named = read_segment_range(path)?;
        if !first || named != range_bytes(1, 1) {
            return Ok(false);
        }
    }
    if !first {
        return Ok(true);
    }
    let Ok((segment, state)) = scan_segment_core(path, 1, false, None, None) else {
        return Ok(false);
    };
    let size = std::fs::metadata(path.join(seg_name(1)))?.len() as i64;
    Ok(segment.end == segment.data_start && size == segment.end && state.partition_count() == 0)
}
