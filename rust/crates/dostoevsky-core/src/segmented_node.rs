//! Mirrors `segmented_node.go`: the `RANGE` file, which names the first and last segment a store needs, the
//! checks for a first initialization that was abandoned part of the way, and the node's half of a segmented
//! store: opening, publishing, committing, retention and reading a page.

use crate::batch::{Limits, Page};
use crate::entry::Checkpoint;
use crate::errors::named;
use crate::errors::{Error, Kind};
use crate::journal::{join, sync_path};
use crate::journal::{Journal, MAX_FRAME};
use crate::node::{
    bytes_of, closed, config_from_json, conflict, empty, expired, from_io, from_seg, invalid, journal_full, limit,
    not_owner, Context, Inner, Node, Partition, Record,
};
use crate::publish_batch::Publication;
use crate::seam;
use crate::seglayer::{
    corrupt, corrupt_log, open_seg_log, open_seg_log_as, read_full_at, scan_segment_core, seg_name, seg_tmp_name,
    FrameReader, MarkWhen, OwnedRecord, Result, Sealed, SegError, SegLog, Source, SEG_HEADER_SIZE,
};
use crate::sync::{sync_dir, SyncDirError};
use dostoevsky_format::checkpoint3::append_checkpoint3;
use dostoevsky_format::crc32c;
use dostoevsky_format::frame3::{
    append_commit3, append_record3, append_topic_def3, nanos_to_time, parse_record3, Commit3, Record3, TopicDef3,
    F3_RECORD,
};
use dostoevsky_format::gobind::Slice;
use dostoevsky_format::gojson::to_string_like_go;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

mod checked_reads;
pub use checked_reads::DocumentLocator;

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
    File::open(join(dir, "RANGE"))?.take(21).read_to_end(&mut b)?;
    Ok(b)
}

/// Checks `RANGE` and that the two segments it names are there. Go's `checkSegmentRange`.
pub fn check_segment_range(dir: &Path) -> Result<()> {
    let b = read_segment_range(dir)
        .map_err(|e| corrupt_log(format!("segment range: {}", named("open", &join(dir, "RANGE"), e))))?;
    if b.len() != 20 || crc32c::checksum(&b[..16]).to_le_bytes() != b[16..] {
        return Err(corrupt_log("invalid segment range"));
    }
    let first = u64::from_le_bytes(b[..8].try_into().expect("eight bytes"));
    let last = u64::from_le_bytes(b[8..16].try_into().expect("eight bytes"));
    if first == 0 || first > last {
        return Err(corrupt_log(""));
    }
    for id in [first, last] {
        let name = join(dir, seg_name(id));
        if let Err(e) = std::fs::metadata(&name) {
            return Err(SegError::Corrupt(crate::seglayer::CorruptLogError {
                segment: id,
                offset: 0,
                reason: format!("required segment unavailable: {}", named("stat", &name, e)),
            }));
        }
    }
    Ok(())
}

/// Writes `RANGE` again unless it already names `first` and the active segment. Go's `ensureSegmentRange`.
pub(crate) fn ensure_segment_range(log: &SegLog, first: u64) -> Result<()> {
    let active = log.active.as_ref().ok_or(SegError::NotStarted)?.id;
    if read_segment_range(&log.dir)? == range_bytes(first, active) {
        return Ok(());
    }
    write_segment_range(log, first)
}

/// Writes `RANGE` for `first` and the active segment: a temporary file, synced, then renamed over the old one,
/// with the point `range.publish` between the two, and the directory synced. Go's `writeSegmentRange`.
pub(crate) fn write_segment_range(log: &SegLog, first: u64) -> Result<()> {
    let active = log.active.as_ref().ok_or(SegError::NotStarted)?.id;
    write_range(&log.dir, first, active)
}

/// Writes `RANGE` in the segment directory `dir` for the segments `first` to `last`.
pub(crate) fn write_range(dir: &Path, first: u64, last: u64) -> Result<()> {
    // Each step's error names the step and the path, as the errors of Go's `os` package do.
    let tmp = join(dir, "RANGE.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| named("open", &tmp, e))?;
    // Go closes the staging file whatever the write and the sync gave, and a close that fails stops the
    // publication like either of them.
    let written = file
        .write_all(&range_bytes(first, last))
        .map_err(|e| named("write", &tmp, e))
        .and_then(|()| crate::sync::sync_file(&file, &tmp));
    crate::sync::closing(written, file, &tmp, false)?;
    seam::at("range.publish").map_err(SegError::Injected)?;
    let to = join(dir, "RANGE");
    std::fs::rename(&tmp, &to).map_err(|e| crate::errors::renamed(&tmp, &to, e))?;
    sync(dir)
}

pub(crate) fn sync(dir: &Path) -> Result<()> {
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
    std::fs::symlink_metadata(join(dir, "segments")).is_ok()
}

/// Undoes a first initialization that was abandoned: empties the marker, then removes the segment directory
/// `path` inside `dir`, syncing at each step so that a crash in the middle leaves a state this can undo again.
/// Go's `clearAbandonedInit`.
pub(crate) fn clear_abandoned_init(marker: &File, dir: &Path, path: &Path) -> Result<()> {
    // The marker is the journal file, opened by its joined path.
    let journal = join(dir, "journal.v1");
    marker.set_len(0).map_err(|e| named("truncate", &journal, e))?;
    crate::sync::sync_file(marker, &journal)?;
    match crate::journal::remove(&join(path, "RANGE")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    sync(path)?;
    match crate::goos::remove_all(path) {
        // Go's RemoveAll does not mind a directory that is already gone.
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    sync(&sync_path(dir))
}

/// Whether the segment directory `path` holds nothing but a first initialization that never completed: at most
/// segment 1, `RANGE` and their temporary files, all regular files; a `RANGE` only together with segment 1 and
/// naming exactly it; and a segment 1 that is a whole start checkpoint of an empty state and nothing after it.
/// Go's `abandonedFirstInit`.
pub fn abandoned_first_init(path: &Path) -> Result<bool> {
    let (mut first, mut ranged) = (false, false);
    for entry in crate::goos::read_dir(path).map_err(io::Error::from)? {
        match entry.name.to_str() {
            Some(name) if name == seg_name(1) => first = true,
            Some("RANGE") => ranged = true,
            Some(name) if name == seg_tmp_name(1) || name == "RANGE.tmp" => {}
            // What a version 4 store writes before its first segment. Go has neither and never made one.
            Some("FORMAT" | "FORMAT.tmp") => {}
            _ => return Ok(false),
        }
        if !entry.is_regular(path)? {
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
    let size = std::fs::metadata(join(path, seg_name(1)))?.len() as i64;
    let whole = size == segment.end || segment.is_full_length();
    Ok(segment.end == segment.data_start && whole && state.partition_count() == 0)
}

/// Makes the segmented store in `dir` a version 4 store, whose active segment is written to its full length, and
/// says whether there was anything to do. The directory must not be open: the locks opening takes are held
/// throughout. No record is copied or moved, sealed segments stay as they are, and there is no way back but a
/// backup taken before. A migration that was interrupted is finished by running this again; until then nothing
/// else opens the store. A workflow store is refused: it stays version 3.
pub fn migrate_format(dir: &Path) -> NodeResult<bool> {
    change_format(dir, false)
}

/// Takes back a migration that [`migrate_format`] began and did not finish, under the same locks, and says
/// whether there was one: the store is version 3 again, to the byte. A store that is version 4 is refused, since
/// records may have been written to it; the way back from there is a backup.
pub fn undo_migrate_format(dir: &Path) -> NodeResult<bool> {
    change_format(dir, true)
}

fn change_format(dir: &Path, undo: bool) -> NodeResult<bool> {
    let journal = join(dir, "journal.v1");
    if let Err(e) = std::fs::metadata(&journal) {
        let why = crate::node::path_error("stat", &journal, &e);
        return Err(Error::other(format!("no store to migrate: {}", why.message())));
    }
    let j = crate::journal::open_journal(dir).map_err(crate::node::from_journal)?;
    let mut b = [0u8; SEGMENT_MARKER.len() + 1];
    let k = read_full_at(j.file(), &mut b, 0).map_err(from_io)?;
    if b[..k].starts_with(WORKFLOW_MAGIC) {
        return Err(workflow_store());
    }
    if b[..k] != *SEGMENT_MARKER.as_bytes() {
        return Err(Error::other(
            "not a segmented store: only a segmented store has a format to migrate",
        ));
    }
    let path = join(dir, "segments");
    check_segment_range(&path).map_err(from_seg)?;
    let migrated = match undo {
        true => crate::seglayer::undo_migration(&path),
        false => crate::seglayer::migrate_to_full(&path, None),
    };
    let migrated = migrated.map_err(from_seg)?;
    drop(j);
    Ok(migrated)
}

// ----- the node's half -----

type NodeResult<T> = crate::errors::Result<T>;

/// Where a segment's tail is rolled over. Go's `segmentTarget`.
const SEGMENT_TARGET: i64 = 8 << 20;

/// What the format marker of a workflow store begins with. Go's `workflowMagic`.
pub(crate) const WORKFLOW_MAGIC: &[u8] = b"DOST-WORKFLOW-02\n";

/// The last byte position the sparse index can hold. A segment's tail is bounded by the rollover target, but its
/// start checkpoint holds every group's state and is not. Go's `segmentPosLimit`, which its tests lower.
pub(crate) static SEGMENT_POS_LIMIT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(u32::MAX as i64);

fn bad_marker() -> Error {
    from_seg(corrupt_log("bad format marker"))
}

/// Go's `errWorkflowStore`, which matches `ErrSegmentedJournal`.
fn workflow_store() -> Error {
    Error::new(
        Kind::SegmentedJournal,
        "this is a workflow store: only the workflow package opens it, and there is no separate inspection tool",
    )
}

/// What the workflow package is told of a store whose segments have their full length.
fn full_length_workflow() -> Error {
    Error::other("the store's segments are version 4, and a workflow store is version 3: it is left as it is")
}

fn record_from(p: &Partition, r: OwnedRecord) -> Record {
    let mut value = Slice::default();
    value.set(r.value);
    Record {
        topic: p.topic.clone(),
        number: p.number,
        key: to_string_like_go(&r.key),
        value,
        id: to_string_like_go(&r.id),
        offset: r.offset as i64,
        time: nanos_to_time(r.time),
        zone: 0,
    }
}

/// Retires sealed segment `id` if nothing needs it any more: it is the oldest sealed segment, and every record in
/// it lies below its partition's retention floor. `RANGE` is moved past the segment and made durable first, then
/// the file is removed and the directory synced, and only then does the log forget the segment. Returns the bytes
/// the file held, or `None`, with every file in place, for a segment that may not go. One pass of the loop in
/// Go's `segmentRetain`, which removes only a contiguous prefix so that a missing segment still shows.
pub(crate) fn retire_segment(log: &mut SegLog, id: u64) -> Result<Option<i64>> {
    log.finish_packing()?;
    if log.ids.first() != Some(&id) {
        return Ok(None);
    }
    let x = log.sealed_index(id)?;
    for pid in x.partitions() {
        let Some(ps) = log.state.part(pid) else {
            // Go indexes its map of states with the ID and would stop the process here.
            return Err(corrupt_log(format!(
                "segment {id} holds records of partition id {pid}, which the log does not define"
            )));
        };
        if x.first(pid) + x.count(pid) > ps.base as u64 {
            return Ok(None);
        }
    }
    let path = join(&log.dir, seg_name(id));
    let size = if log.packed {
        Sealed::open(&path, id)?.len
    } else {
        std::fs::metadata(&path)?.len() as i64
    };
    if let Err(e) = write_segment_range(log, id + 1) {
        return Err(log.fail(e));
    }
    crate::journal::remove(&path)?;
    // Persist each prefix deletion before deleting its successor.
    if let Err(e) = sync(&log.dir) {
        return Err(log.fail(e));
    }
    log.retire(id);
    Ok(Some(size))
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    topic: &'a str,
    key: &'a str,
    id: &'a str,
    value: Option<&'a [u8]>,
}
trait PublicationSource {
    fn entry(&self) -> Entry<'_>;
}
impl PublicationSource for Publication {
    fn entry(&self) -> Entry<'_> {
        Entry {
            topic: &self.topic,
            key: &self.message.key,
            id: &self.message.id,
            value: self.message.value.as_deref(),
        }
    }
}
impl Inner {
    /// Decides whether the directory is a segmented store, and opens or creates it if so. Go's `openSegments`.
    pub(crate) fn open_segments(
        &mut self,
        j: &Journal,
        dir: &Path,
        raw: &[u8],
        requested: bool,
        workflow: bool,
    ) -> NodeResult<bool> {
        let mut b = [0u8; SEGMENT_MARKER.len()];
        let k = read_full_at(j.file(), &mut b, 0).map_err(from_io)?;
        let head = &b[..k];
        let mut marked = head == SEGMENT_MARKER.as_bytes();
        let partial = partial_marker(dir, head);
        if head.starts_with(WORKFLOW_MAGIC) {
            if !workflow {
                return Err(workflow_store());
            }
            marked = true;
        }
        let path = join(dir, "segments");
        if !marked && k != 0 && !partial {
            if k < SEGMENT_MARKER.len() && std::fs::metadata(&path).is_ok() {
                return Err(bad_marker());
            }
            if requested {
                return Err(Error::new(
                    Kind::Invalid,
                    "invalid argument: existing journal requires migration",
                ));
            }
            return Ok(false);
        }
        if !marked {
            match std::fs::symlink_metadata(&path) {
                Ok(info) => {
                    // The marker is written before the first append, so a first initialization that stopped
                    // short of it acknowledged nothing. Only its own leftovers are removed, and only from a real
                    // directory: through a link they could be another store's, which this lock does not cover.
                    let abandoned = requested && info.is_dir() && abandoned_first_init(&path).map_err(from_seg)?;
                    if !abandoned {
                        if partial {
                            return Err(bad_marker());
                        }
                        return Err(Error::other("unmarked segmented directory; refusing initialization"));
                    }
                    clear_abandoned_init(j.file(), dir, &path).map_err(from_seg)?;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(from_io(e)),
            }
            if !requested {
                return Ok(false);
            }
        }
        if marked {
            check_segment_range(&path).map_err(from_seg)?;
        }
        // A workflow store reads its segments by their size and stays version 3 whatever the environment says.
        let mut log = match workflow {
            true => open_seg_log_as(&path, false, MarkWhen::default()),
            false => open_seg_log(&path),
        }
        .map_err(from_seg)?;
        if workflow && log.is_full_length() {
            // The witness is checked and the tail past it removed by the file's size, which in a full-length
            // segment is not where the data ends: a version 4 store is refused before anything of it is cut.
            return Err(full_length_workflow());
        }
        if marked {
            let Some(active) = log.active.as_ref().map(|a| a.id) else {
                return Err(Error::other("segmented store has no active segment"));
            };
            let saved = config_from_json(log.state.config())?;
            if saved.node != self.cfg.node
                || saved.nodes.get().unwrap_or_default() != self.cfg.nodes.get().unwrap_or_default()
            {
                return Err(invalid());
            }
            let own: BTreeMap<&str, i64> = self
                .cfg
                .topics
                .iter()
                .flatten()
                .map(|(t, n)| (t.as_str(), *n))
                .collect();
            let saved_topics = saved.topics.as_deref().unwrap_or_default();
            if saved_topics
                .iter()
                .any(|(t, count)| own.get(t.as_str()).copied().unwrap_or(0) != *count)
            {
                return Err(invalid());
            }
            if saved_topics.len() != own.len() {
                log.state.set_config(raw);
                let id = active + 1;
                let cp = log.state.snapshot(id, id);
                log.roll(&cp).map_err(from_seg)?;
            }
            let first = log
                .ids
                .first()
                .copied()
                .unwrap_or(log.active.as_ref().expect("checked above").id);
            ensure_segment_range(&log, first).map_err(from_seg)?;
        } else {
            log.state.set_config(raw);
            let cp = log.state.snapshot(1, 1);
            log.start(&cp).map_err(from_seg)?;
            write_segment_range(&log, 1).map_err(from_seg)?;
            sync(&sync_path(dir)).map_err(from_seg)?;
            let journal = join(dir, "journal.v1");
            j.file()
                .write_all_at(SEGMENT_MARKER.as_bytes(), 0)
                .map_err(|e| from_io(named("write", &journal, e)))?;
            crate::sync::sync_file(j.file(), &journal).map_err(from_io)?;
        }
        let active = log.active.as_ref().expect("a store that opened has an active segment");
        log.bytes = active.end;
        if active.torn.bytes > 0 {
            self.truncated = active.torn;
        }
        for id in log.ids.clone() {
            let name = join(&path, seg_name(id));
            log.bytes += if log.packed {
                Sealed::logical_size(&name, id).map_err(from_io)?
            } else {
                std::fs::metadata(name).map_err(from_io)?.len() as i64
            };
        }
        log.enable_id_filters();
        self.segments = Some(std::sync::Mutex::new(log));
        self.roll_bytes = SEGMENT_TARGET;
        #[cfg(feature = "codec-probe")]
        if std::env::var_os("TRIAL_SMALL_ROLL").is_some() {
            self.roll_bytes = 256 << 10;
        }
        Ok(true)
    }

    /// Go's `segmentRecord`.
    pub(crate) fn segment_record(log: &mut SegLog, p: &Partition, offset: i64) -> NodeResult<Record> {
        let pid = log.state.pid(&p.key()).unwrap_or(0);
        let r = log.read_record(pid, offset as u64).map_err(from_seg)?;
        Ok(record_from(p, r))
    }

    /// The record already stored under a message ID in the partition, if one is. Go's `segmentPrior`.
    pub(crate) fn segment_prior(log: &mut SegLog, p: &Partition, id: &str) -> NodeResult<Option<Record>> {
        let Some(pid) = log.state.pid(&p.key()) else {
            return Ok(None);
        };
        let base = log.state.part(pid).map_or(0, |ps| ps.base) as u64;
        let window = log.ids.len();
        let (mut found, mut read_err) = (None, None);
        let searched = log.find_ids(pid, id.as_bytes(), window, &mut |segment, off, index, reader| {
            if off < base {
                return false;
            }
            let Some(pos) = index.find(pid, off) else {
                read_err = Some(corrupt_log(""));
                return true;
            };
            match reader.read(segment, pos, pid, off) {
                Err(e) => {
                    read_err = Some(e);
                    true
                }
                Ok(rec) if rec.id == id.as_bytes() => {
                    found = Some(record_from(p, rec));
                    true
                }
                Ok(_) => false,
            }
        });
        // Go's errors.Join: the first error's kinds decide, and the texts stand on two lines.
        match (searched.err().map(from_seg), read_err.map(from_seg)) {
            (None, None) => Ok(found),
            (Some(e), None) | (None, Some(e)) => Err(e),
            (Some(a), Some(b)) => {
                let mut joined = Error::other(format!("{}\n{}", a.message(), b.message()));
                for kind in Kind::ALL {
                    if a.is(kind) || b.is(kind) {
                        joined = joined.also(kind);
                    }
                }
                Err(joined)
            }
        }
    }

    /// Go's `segmentRoll`.
    pub(crate) fn segment_roll(log: &mut SegLog, cp: &dostoevsky_format::checkpoint3::Checkpoint3) -> NodeResult<()> {
        log.roll(cp).map_err(from_seg)?;
        let first = log.ids[0];
        if let Err(e) = write_segment_range(log, first) {
            return Err(from_seg(log.fail(e)));
        }
        log.bytes += log.active.as_ref().expect("a rolled log has an active segment").end;
        Ok(())
    }

    /// Appends frames, rolling first when the active tail is full. `indexed` says the frames hold records, whose
    /// positions the sparse index must be able to store. Go's `segmentAppend`.
    pub(crate) fn segment_append(
        &self,
        log: &mut SegLog,
        frames: &[u8],
        ceiling: i64,
        indexed: bool,
    ) -> NodeResult<()> {
        log.check_failed().map_err(from_seg)?;
        let active = log.active.as_ref().expect("an open store has an active segment");
        // A catalog checkpoint may exceed the segment target. Count only the appended tail.
        // A full-length segment that has no room left for the frames is rolled as well, and its successor is made
        // with room for them.
        let fits = active.fits(frames.len());
        if active.end - active.data_start >= self.roll_bytes || !fits {
            let id = active.id + 1;
            let cp = log.state.snapshot(id, id);
            if ceiling > 0 {
                let mut encoded = Vec::new();
                append_checkpoint3(&mut encoded, &cp).map_err(|e| from_seg(SegError::Checkpoint(e)))?;
                if (encoded.len() + SEG_HEADER_SIZE + frames.len()) as i64 > ceiling - log.bytes {
                    return Err(journal_full());
                }
            }
            if !fits {
                log.next_room = frames.len() as i64;
            }
            Self::segment_roll(log, &cp)?;
        }
        if ceiling > 0 && frames.len() as i64 > ceiling - log.bytes {
            return Err(journal_full());
        }
        // Refused before anything is written: a record past the limit would be acknowledged and then looked up
        // at a truncated position.
        let end = log.active.as_ref().expect("checked above").end;
        if indexed && frames.len() as i64 > SEGMENT_POS_LIMIT.load(std::sync::atomic::Ordering::Relaxed) - end {
            return Err(Error::new(
                Kind::Limit,
                "size limit exceeded: the segment's checkpoint leaves no indexable room for records; reduce consumer \
                 group state",
            ));
        }
        log.append(frames).map_err(from_seg)?;
        log.bytes += frames.len() as i64;
        Ok(())
    }

    /// Go's `segmentBatch`.
    pub(crate) fn segment_batch(
        &mut self,
        log: &mut SegLog,
        ctx: &Context,
        items: &[Publication],
    ) -> NodeResult<Vec<Record>> {
        self.batch_receipts(log, ctx, items, |_, _, _| Ok(()), None)
    }
    fn batch_receipts<T: PublicationSource>(
        &mut self,
        log: &mut SegLog,
        ctx: &Context,
        items: &[T],
        mut on_fresh: impl FnMut(usize, u64, Entry<'_>) -> NodeResult<()>,
        mut slots: Option<&mut [CommitSlot]>,
    ) -> NodeResult<Vec<Record>> {
        log.check_failed().map_err(from_seg)?;
        let mut seen: HashMap<(Partition, String), usize> = HashMap::new();
        // Each record written: its place in `out`, where its frame starts in the buffer, its partition ID.
        let mut steps: Vec<(usize, usize, u32)> = Vec::new();
        let mut pids: BTreeMap<Partition, u32> = BTreeMap::new();
        let mut counts: BTreeMap<Partition, i64> = BTreeMap::new();
        let mut next_pid = log.state.next_pid();
        let mut out: Vec<Record> = if slots.is_some() {
            Vec::new()
        } else {
            vec![Record::default(); items.len()]
        };
        let mut times: Vec<i64> = vec![0; items.len()];
        let mut buf = std::mem::take(&mut log.publish_buf);
        buf.clear();
        let mut input_bytes = 0usize;
        let frame = |e| from_seg(SegError::Frame(e));
        if items.len() > 1 {
            ctx.err()?;
            log.group_ids(items.iter().filter_map(|item| {
                let item = item.entry();
                let m = item;
                if m.id.is_empty() || m.id.len() > 256 || m.key.len() > 4096 {
                    return None;
                }
                let p = self.partition(item.topic, m.key).ok()?;
                Some((p.key(), m.id.as_bytes()))
            }))
            .map_err(from_seg)?;
        }
        for (i, item) in items.iter().enumerate() {
            ctx.err()?;
            let item = item.entry();
            let m = item;
            let value = m.value.unwrap_or_default();
            input_bytes += value.len() + m.key.len() + m.id.len() + item.topic.len();
            if input_bytes > MAX_FRAME {
                return Err(limit());
            }
            if value.len() > crate::node::MAX_VALUE || m.key.len() > 4096 || m.id.len() > 256 {
                return Err(limit());
            }
            let p = self.partition(item.topic, m.key)?;
            if self.owner(&p)? != self.cfg.node {
                return Err(not_owner());
            }
            if !m.id.is_empty() {
                let key = (p.clone(), m.id.to_owned());
                if let (Some(dst), Some(&j)) = (slots.as_deref_mut(), seen.get(&key)) {
                    let prior = items[j].entry();
                    if prior.key != m.key || prior.value.unwrap_or_default() != value {
                        return Err(conflict());
                    }
                    dst[i] = CommitSlot::Duplicate(dst[j].offset());
                    continue;
                }
                let prior = match seen.get(&key) {
                    Some(j) => Some(out[*j].clone()),
                    None => Self::segment_prior(log, &p, m.id)?,
                };
                if let Some(prior) = prior {
                    if prior.key != m.key || bytes_of(&prior.value) != value {
                        return Err(conflict());
                    }
                    if let Some(dst) = slots.as_deref_mut() {
                        dst[i] = CommitSlot::Duplicate(prior.offset);
                    } else {
                        out[i] = prior;
                    }
                    continue;
                }
                if items.len() > 1 {
                    seen.insert(key, i);
                }
            }
            let mut base = 0;
            let pid = match (log.state.pid(&p.key()), pids.get(&p)) {
                (Some(pid), _) => {
                    base = log.state.part(pid).map_or(0, |ps| ps.next);
                    pid
                }
                (None, Some(pid)) => *pid,
                (None, None) => {
                    if next_pid == u32::MAX {
                        return Err(limit());
                    }
                    let pid = next_pid;
                    next_pid += 1;
                    pids.insert(p.clone(), pid);
                    let def = TopicDef3 {
                        partition: pid,
                        number: p.number as u32,
                        topic: p.topic.as_bytes(),
                    };
                    append_topic_def3(&mut buf, &def).map_err(frame)?;
                    pid
                }
            };
            let count = counts.entry(p.clone()).or_default();
            let now = seam::now_nanos();
            let off = base + *count;
            if let Some(dst) = slots.as_deref_mut() {
                dst[i] = CommitSlot::Fresh(off);
            } else {
                out[i] = crate::node::record_of(
                    &p,
                    crate::node::Message {
                        key: m.key.into(),
                        id: m.id.into(),
                        value: m.value.map(Vec::from),
                    },
                    off,
                    nanos_to_time(now),
                );
            }
            *count += 1;
            steps.push((i, buf.len(), pid));
            let rec = Record3 {
                partition: pid,
                offset: off as u64,
                time: now,
                key: m.key.as_bytes(),
                id: m.id.as_bytes(),
                value,
            };
            on_fresh(i, off as u64, item)?;
            times[i] = now;
            append_record3(&mut buf, &rec).map_err(frame)?;
            if buf.len() > MAX_FRAME {
                return Err(limit());
            }
        }
        if buf.is_empty() {
            return Ok(out);
        }
        self.segment_append(log, &buf, self.max_bytes, true)?;
        for (p, pid) in &pids {
            if let Err(e) = log.state.define(*pid, p.key()) {
                return Err(from_seg(log.fail(SegError::Log(e))));
            }
        }
        let start = log.active.as_ref().expect("checked by the append").end - buf.len() as i64;
        for (i, at, pid) in &steps {
            let off = slots.as_deref().map_or_else(|| out[*i].offset, |dst| dst[*i].offset());
            if let Some(ps) = log.state.part_mut(*pid) {
                ps.next += 1;
            }
            let seen = Record3 {
                partition: *pid,
                offset: off as u64,
                time: times[*i],
                id: items[*i].entry().id.as_bytes(),
                ..Default::default()
            };
            log.observe(&seen, start + *at as i64);
        }
        self.signal();
        // Large bursts use transient storage. Keep a small working buffer only.
        if buf.capacity() <= 64 << 10 {
            buf.clear();
            log.publish_buf = buf;
        }
        Ok(out)
    }

    /// Go's `segmentCommit`.
    pub(crate) fn segment_commit(&mut self, log: &mut SegLog, c: &Checkpoint) -> NodeResult<()> {
        let p = Partition::new(&c.topic, c.number);
        let pid = log.state.pid(&p.key()).unwrap_or(0);
        let cmd = Commit3 {
            partition: pid,
            group: c.group.as_bytes(),
            next: c.next as u64,
            expected: c.expected.map(|e| e as u64),
            state: bytes_of(&c.state),
        };
        let mut frame = Vec::new();
        append_commit3(&mut frame, &cmd).map_err(|e| from_seg(SegError::Frame(e)))?;
        self.segment_append(log, &frame, self.commit_ceiling(), false)?;
        if let Err(e) = log.state.apply_commit(&cmd) {
            return Err(from_seg(log.fail(SegError::Log(e))));
        }
        Ok(())
    }

    /// Go's `segmentRetain`.
    pub(crate) fn segment_retain(&mut self, log: &mut SegLog, floors: &BTreeMap<Partition, i64>) -> NodeResult<()> {
        log.check_failed().map_err(from_seg)?;
        let changed = floors.iter().any(|(p, f)| Self::bounds_in(log, p).0 != *f);
        if !changed && log.ids.is_empty() {
            return Ok(());
        }
        let wanted: BTreeMap<u32, i64> = floors
            .iter()
            .filter_map(|(p, f)| Some((log.state.pid(&p.key())?, *f)))
            .collect();
        if changed {
            let id = log.active.as_ref().expect("an open store has an active segment").id + 1;
            let mut cp = log.state.snapshot(id, id);
            for part in &mut cp.partitions {
                if let Some(f) = wanted.get(&part.partition) {
                    part.base = *f as u64;
                }
            }
            Self::segment_roll(log, &cp)?;
        }
        self.invalidate_routes();
        for (pid, f) in &wanted {
            if let Some(ps) = log.state.part_mut(*pid) {
                ps.base = *f;
            }
        }
        self.signal();
        // Removing only a contiguous prefix preserves the missing-segment corruption check.
        while let Some(old) = log.ids.first().copied() {
            match retire_segment(log, old).map_err(from_seg)? {
                Some(size) => log.bytes -= size,
                None => break,
            }
        }
        Ok(())
    }

    /// Scans forward from a sparse index entry. The caller holds the node's lock for reading. Go's
    /// `readSegmentPage`.
    pub(crate) fn read_segment_page(
        &self,
        log: &mut SegLog,
        ctx: &Context,
        p: &Partition,
        start: i64,
        mut lim: Limits,
    ) -> NodeResult<Page> {
        let mut page = Page {
            records: Vec::new(),
            next: start,
        };
        if start < 0 {
            return Err(invalid());
        }
        if self.owner(p)? != self.cfg.node {
            return Err(not_owner());
        }
        let (base, next) = Self::bounds_in(log, p);
        if start >= next {
            return Err(empty());
        }
        if start < base {
            return Err(expired());
        }
        let pid = log.state.pid(&p.key()).unwrap_or(0);
        while page.next < next && (page.records.len() as i64) < lim.records {
            ctx.err()?;
            let (id, mut pos) = log.locate(pid, page.next as u64).map_err(from_seg)?;
            let next_before = page.next;
            let active = log.active.as_ref().expect("an open store has an active segment");
            let sealed;
            let (file, size): (&dyn Source, i64) = if id == active.id {
                (active.file(), active.end)
            } else {
                sealed = Sealed::open(&join(&log.dir, seg_name(id)), id).map_err(from_io)?;
                let size = sealed.len;
                (&sealed, size)
            };
            let mut reader = FrameReader::new(file, size, 64 << 10);
            let mut done = false;
            while pos < size {
                ctx.err()?;
                let (typ, body, k) = match reader.next(pos) {
                    Ok(frame) => frame,
                    Err(e) => return Err(from_seg(corrupt::<()>(id, pos, e).unwrap_err())),
                };
                pos += k as i64;
                if typ != F3_RECORD {
                    continue;
                }
                let r = parse_record3(&reader.buf[body]).map_err(|e| from_seg(SegError::Frame(e)))?;
                if r.partition != pid || r.offset < page.next as u64 {
                    continue;
                }
                if r.offset != page.next as u64 {
                    let missing = format!("missing offset {}", page.next);
                    return Err(from_seg(corrupt::<()>(id, pos, missing).unwrap_err()));
                }
                let cost = (r.key.len() + r.id.len() + r.value.len()) as i64;
                if cost > lim.bytes {
                    if page.records.is_empty() {
                        return Err(limit());
                    }
                    done = true;
                    break;
                }
                lim.bytes -= cost;
                let owned = OwnedRecord {
                    partition: pid,
                    offset: r.offset,
                    time: r.time,
                    key: r.key.to_vec(),
                    id: r.id.to_vec(),
                    value: r.value.to_vec(),
                };
                page.records.push(record_from(p, owned));
                page.next += 1;
                if page.records.len() as i64 == lim.records {
                    done = true;
                    break;
                }
            }
            if done {
                break;
            }
            if next_before == page.next {
                let missing = format!("missing offset {}", page.next);
                return Err(from_seg(corrupt::<()>(id, pos, missing).unwrap_err()));
            }
        }
        Ok(page)
    }
}

impl Node {
    /// Turns on admission by frequency for the cache of sealed indexes. Call after opening a segmented node.
    /// False on legacy storage. Cache policy belongs to the process and has no effect on durable state. Go's
    /// `EnableIndexAdmission` (`admission.go`).
    pub fn enable_index_admission(&self) -> bool {
        match self.read_lock().seg() {
            Some(mut log) => {
                log.enable_index_admission();
                true
            }
            None => false,
        }
    }

    /// Verifies the ID filters of the sealed segments and builds any that are missing. Use it before admitting
    /// traffic to move first-use work off the publish path. It takes the writer lock for the operation.
    /// Cancellation takes effect between segments. Go's `PrepareIDFilters` (`idfilter.go`).
    pub fn prepare_id_filters(&self, ctx: &Context) -> NodeResult<()> {
        let mut n = self.write_lock();
        if n.closed {
            return Err(closed());
        }
        if n.segments.is_none() {
            return Err(invalid());
        }
        n.with_log(|_, log| {
            let mut ended = Ok(());
            log.prepare_id_filters(&mut || {
                ended = ctx.err();
                ended.is_ok()
            })
            .map_err(from_seg)?;
            ended
        })
    }
}

/// A secondary index supplies logical identity only. Physical positions are
/// resolved inside the batch and cannot be replayed in a different epoch.
#[derive(Clone, Copy, Debug)]
pub struct DocumentLocator<'a> {
    pub offset: i64,
    pub expected_id: &'a str,
}

// An open descriptor pins the actual inode even after retention unlinks its name.
// Capture the logical end as well: later appends must not widen the snapshot.
struct PinnedFile {
    file: Sealed,
    end: i64,
}
mod read_routes;
pub(crate) use read_routes::ReadRoutes;
struct PinnedRead<'a> {
    pid: u32,
    files: BTreeMap<u64, PinnedFile>,
    positions: Vec<(u64, i64, DocumentLocator<'a>)>,
}

impl Node {
    /// Materialize an ordered batch in one segmented partition, below the
    /// exclusive upper offset. The cut is a visibility bound, not authorization.
    /// Fails as a unit on expiry, cancellation, a missing record or ID mismatch.
    /// At most 128 journal handles are pinned at once. Large requests
    /// retain a single upper cut and return all rows or an error.
    pub fn read_at_checked(
        &self,
        ctx: &Context,
        p: &Partition,
        upper: i64,
        items: &[DocumentLocator<'_>],
    ) -> NodeResult<Vec<Record>> {
        if items.len() <= 128 {
            return self.read_checked_group(ctx, p, upper, items);
        }
        let epoch = self.routes().generation();
        let mut rows = Vec::with_capacity(items.len());
        for group in items.chunks(128) {
            rows.extend(self.read_checked_group(ctx, p, upper, group)?);
        }
        // Committed offsets and IDs never change. If retention or close
        // raced the groups, validate their common cut before releasing rows.
        if epoch != self.routes().generation() {
            let n = self.read_lock();
            n.check_stream(p)?;
            let (base, next) = n.stream_bounds(p);
            if upper > next {
                return Err(invalid());
            }
            if items.iter().any(|i| i.offset < base) {
                return Err(expired());
            }
        }
        ctx.err()?;
        Ok(rows)
    }

    fn read_checked_group(
        &self,
        ctx: &Context,
        p: &Partition,
        upper: i64,
        items: &[DocumentLocator<'_>],
    ) -> NodeResult<Vec<Record>> {
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        let pin = crate::seglayer::probe::timer(0);
        let epoch = self.pin_reads(ctx, p, upper, items)?;
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        drop(pin);
        epoch.read(ctx, p)
    }

    fn pin_reads<'a>(
        &self,
        ctx: &Context,
        p: &Partition,
        upper: i64,
        items: &[DocumentLocator<'a>],
    ) -> NodeResult<PinnedRead<'a>> {
        ctx.err()?;
        if items
            .iter()
            .any(|i| i.expected_id.is_empty() || i.expected_id.len() > 256)
        {
            return Err(invalid());
        }
        if let Some(pin) = self.routes().try_pin(Some(self), ctx, p, upper, items) {
            return Ok(pin);
        }
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        crate::seglayer::probe::route(3, 1);
        self.pin_positions(ctx, p, upper, items)
    }

    fn pin_positions<'a>(
        &self,
        ctx: &Context,
        p: &Partition,
        upper: i64,
        items: &[DocumentLocator<'a>],
    ) -> NodeResult<PinnedRead<'a>> {
        ctx.err()?;
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        let wait = crate::seglayer::probe::fetch_timer(0);
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        crate::seglayer::probe::route(2, items.len() as u64);
        let n = self.read_lock();
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        drop(wait);
        n.check_stream(p)?;
        let (base, next) = n.stream_bounds(p);
        if upper < 0 || upper > next {
            return Err(invalid());
        }
        if upper < base {
            return Err(expired());
        }
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        let wait = crate::seglayer::probe::fetch_timer(1);
        let mut log = n.seg().ok_or_else(invalid)?;
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
        drop(wait);
        let pid = log.state.pid(&p.key()).unwrap_or(0);
        let mut files = BTreeMap::new();
        let mut positions = Vec::with_capacity(items.len());
        for &item in items {
            ctx.err()?;
            if item.offset < 0 || item.offset >= upper {
                return Err(invalid());
            }
            if item.offset < base {
                return Err(expired());
            }
            let (id, pos) = log.locate_checked(pid, item.offset as u64).map_err(from_seg)?;
            let full = files.len() >= 128;
            if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(id) {
                if full {
                    return Err(limit());
                }
                let pinned = if let Some(active) = log.active.as_ref().filter(|a| a.id == id) {
                    PinnedFile {
                        file: Sealed::raw(active.file().try_clone().map_err(from_io)?, active.end),
                        end: active.end,
                    }
                } else {
                    let file = Sealed::open(&join(&log.dir, seg_name(id)), id).map_err(from_io)?;
                    let end = file.len;
                    PinnedFile { file, end }
                };
                slot.insert(pinned);
            }
            positions.push((id, pos, item));
        }
        self.routes().remember(&log, p, pid, base, next, files.keys().copied());
        Ok(PinnedRead { pid, files, positions })
    }
}

/// A short, contiguous range pinned to immutable file extents. Dropping
/// this handle releases the descriptors even after a segment is retired.
pub struct CheckedWindow {
    partition: Partition,
    first: i64,
    pid: u32,
    files: BTreeMap<u64, PinnedFile>,
    positions: Vec<(u64, i64)>,
}

impl Node {
    /// Pin up to 1024 committed offsets. Identity checks still happen at read time.
    pub fn pin_window(&self, ctx: &Context, p: &Partition, first: i64, end: i64) -> NodeResult<CheckedWindow> {
        if first < 0 || first >= end || end - first > 1024 {
            return Err(invalid());
        }
        let items: Vec<_> = (first..end)
            .map(|offset| DocumentLocator {
                offset,
                expected_id: "",
            })
            .collect();
        let epoch = self.pin_positions(ctx, p, end, &items)?;
        Ok(CheckedWindow {
            partition: p.clone(),
            first,
            pid: epoch.pid,
            files: epoch.files,
            positions: epoch.positions.into_iter().map(|(id, pos, _)| (id, pos)).collect(),
        })
    }
}

impl CheckedWindow {
    /// Return None for a batch outside this window. Never fall back on corruption.
    pub fn read_checked(
        &self,
        ctx: &Context,
        upper: i64,
        items: &[DocumentLocator<'_>],
    ) -> NodeResult<Option<Vec<Record>>> {
        ctx.err()?;
        if items
            .iter()
            .any(|i| i.offset < self.first || i.offset - self.first >= self.positions.len() as i64)
        {
            return Ok(None);
        }
        let mut rows = Vec::with_capacity(items.len());
        for item in items {
            ctx.err()?;
            if item.offset >= upper || item.expected_id.is_empty() || item.expected_id.len() > 256 {
                return Err(invalid());
            }
            let (id, pos) = self.positions[(item.offset - self.first) as usize];
            let f = &self.files[&id];
            let r = crate::seglayer::read_record_chunk(&f.file, f.end, id, pos, self.pid, item.offset as u64, 4096)
                .map_err(from_seg)?;
            if r.id != item.expected_id.as_bytes() {
                return Err(conflict());
            }
            rows.push(record_from(&self.partition, r));
        }
        ctx.err()?;
        Ok(Some(rows))
    }
}

impl PinnedRead<'_> {
    fn read(self, ctx: &Context, p: &Partition) -> NodeResult<Vec<Record>> {
        // The file handles and logical ends were pinned before reordering.
        let mut plan: Vec<_> = (0..self.positions.len()).collect();
        plan.sort_unstable_by_key(|&i| (self.positions[i].0, self.positions[i].1));
        let mut records = vec![Record::default(); plan.len()];
        for i in plan {
            let (id, pos, item) = self.positions[i];
            ctx.err()?;
            let f = &self.files[&id];
            let r = crate::seglayer::read_record_chunk(&f.file, f.end, id, pos, self.pid, item.offset as u64, 4096)
                .map_err(from_seg)?;
            if r.id != item.expected_id.as_bytes() {
                return Err(conflict());
            }
            records[i] = record_from(p, r);
        }
        ctx.err()?;
        Ok(records)
    }
}

#[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
impl Node {
    /// Opt into the Rust-only packed store format before the first roll.
    /// The durable format guard precedes any replacement of a sealed log.
    #[cfg(feature = "sealed-zstd")]
    pub fn enable_sealed_zstd(&self) -> crate::errors::Result<()> {
        self.select_codec(false)
    }
    #[cfg(feature = "sealed-lz4")]
    pub fn enable_sealed_lz4(&self) -> crate::errors::Result<()> {
        self.select_codec(true)
    }
    fn select_codec(&self, lz4: bool) -> crate::errors::Result<()> {
        let owner = self.write_lock();
        let mut log = owner.seg().ok_or_else(invalid)?;
        if log.packed {
            return if log.lz4 == lz4 { Ok(()) } else { Err(invalid()) };
        }
        if !log.ids.is_empty() || log.full_length.is_some() || log.active.is_none() {
            return Err(invalid());
        }
        crate::seglayer::write_format(
            &log.dir,
            if lz4 {
                crate::seglayer::StoreFormat::Lz4
            } else {
                crate::seglayer::StoreFormat::Packed
            },
        )
        .map_err(from_seg)?;
        log.packed = true;
        log.lz4 = lz4;
        Ok(())
    }
}

#[cfg(test)]
mod locator_tests {
    use super::*;
    use crate::node::Message;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(feature = "sealed-zstd")]
    #[test]
    fn sealed_zstd_preserves_external_ids_and_fails_closed() {
        packed_ids(false);
    }
    #[cfg(feature = "sealed-lz4")]
    #[test]
    fn sealed_lz4_preserves_external_ids_and_fails_closed() {
        packed_ids(true);
    }
    #[cfg(any(feature = "sealed-zstd", feature = "sealed-lz4"))]
    fn packed_ids(lz4: bool) {
        let _turn = crate::seam::test_turn();
        let dir = std::env::temp_dir().join(format!(
            "packed-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let cfg = config_from_json(br#"{"Node":"a","Nodes":["a"],"Topics":{"jobs":1}}"#).unwrap();
        let n = Node::open_segmented(&dir, &cfg).unwrap();
        n.select_codec(lz4).unwrap();
        n.use_route_filters();
        assert!(n.select_codec(!lz4).is_err());
        let p = Partition::new("jobs", 0);
        let ctx = Context::background();
        let ids = [
            "395ec3bd-8206-42ae-a185-2e846ab30ed0",
            "session-8/seq/13",
            "external-key-839",
        ];
        let msg = |i: usize| Message {
            id: ids[i].into(),
            value: Some(vec![9; 38000]),
            ..Default::default()
        };
        for i in 0..3 {
            assert_eq!(n.publish(&ctx, "jobs", msg(i)).unwrap().offset, i as i64);
        }
        let items = [
            DocumentLocator {
                offset: 2,
                expected_id: ids[2],
            },
            DocumentLocator {
                offset: 1,
                expected_id: ids[1],
            },
        ];
        let pinned = n.pin_window(&ctx, &p, 1, 3).unwrap();
        n.retain(&ctx, &[(p.clone(), 1)].into()).unwrap();
        assert_eq!(pinned.read_checked(&ctx, 3, &items).unwrap().unwrap().len(), 2);
        let (cut, bytes0, keep) = n.checkpoint_routes(&dir, &p).unwrap();
        assert_eq!(cut, 3);
        assert_eq!(keep.len(), 1);
        n.close().unwrap();
        drop(n);
        let seg = dir.join("segments");
        let path = seg.join(seg_name(1));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], if lz4 { b"DOSTL001" } else { b"DOSTZ001" });
        // Lose hints and leave an unfinished replacement. Repair must use logical offsets.
        let _ = std::fs::remove_file(seg.join("seg-0000000000000001.idx"));
        std::fs::write(seg.join(seg_tmp_name(1)), b"torn").unwrap();
        let n = Node::open_segmented(&dir, &cfg).unwrap();
        n.use_route_filters();
        n.restore_routes(&dir, cut, &bytes0).unwrap();
        let page = n
            .read_batch(
                &ctx,
                &p,
                1,
                Limits {
                    records: 2,
                    bytes: 1 << 20,
                },
                false,
            )
            .unwrap();
        assert_eq!(page.records.len(), 2);
        assert_eq!(page.records[0].id, ids[1]);
        for i in 1..3 {
            assert_eq!(n.publish(&ctx, "jobs", msg(i)).unwrap().offset, i as i64)
        }
        let got = n.read_at_checked(&ctx, &p, 3, &items).unwrap();
        assert_eq!(got[0].id, ids[2]);
        assert_eq!(got[1].value.get().unwrap(), &vec![9; 38000]);
        let wrong = [DocumentLocator {
            offset: 2,
            expected_id: ids[1],
        }];
        assert!(n.read_at_checked(&ctx, &p, 3, &wrong).is_err());
        for at in [bytes.len() - 1, 32, 16] {
            let mut bad = bytes.clone();
            bad[at] ^= 1;
            std::fs::write(&path, bad).unwrap();
            assert!(n.read_at_checked(&ctx, &p, 3, &items).is_err());
            std::fs::write(&path, &bytes).unwrap();
        }
        n.close().unwrap();
        assert!(n.routes().try_pin(None, &ctx, &p, 3, &items).is_none());
        assert!(n.read_at_checked(&ctx, &p, 3, &items).unwrap_err().is(Kind::Closed));
        crate::goos::remove_all(&dir).unwrap();
    }
    #[test]
    fn checked_batch_pins_files_through_retirement_without_id_lookups() {
        let _turn = crate::seam::test_turn();
        let dir = std::env::temp_dir().join(format!(
            "locator-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let cfg = config_from_json(br#"{"Node":"a","Nodes":["a"],"Topics":{"jobs":1}}"#).unwrap();
        let n = Node::open_segmented(&dir, &cfg).unwrap();
        let p = Partition::new("jobs", 0);
        let ctx = Context::background();
        for i in 0..40 {
            n.publish(
                &ctx,
                "jobs",
                Message {
                    id: format!("j{i}"),
                    value: Some(vec![i]),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        // Seal one segment without discarding the offsets used in this batch.
        n.retain(&ctx, &[(p.clone(), 1)].into()).unwrap();
        n.publish(
            &ctx,
            "jobs",
            Message {
                id: "new".into(),
                value: Some(vec![40]),
                ..Default::default()
            },
        )
        .unwrap();
        n.close().unwrap();
        drop(n);
        let n = Node::open_segmented(&dir, &cfg).unwrap();
        let counters = || n.read_lock().seg().unwrap().counters();
        let before = counters();
        let items = [
            DocumentLocator {
                offset: 40,
                expected_id: "new",
            },
            DocumentLocator {
                offset: 31,
                expected_id: "j31",
            },
            DocumentLocator {
                offset: 1,
                expected_id: "j1",
            },
            DocumentLocator {
                offset: 31,
                expected_id: "j31",
            },
        ];
        let window = n.pin_window(&ctx, &p, 1, 41).unwrap();
        assert!(window.read_checked(&ctx, 40, &items).is_err());
        assert!(window
            .read_checked(
                &ctx,
                41,
                &[DocumentLocator {
                    offset: 0,
                    expected_id: "j0"
                }]
            )
            .unwrap()
            .is_none());
        // A mixed batch must resolve while the writer owns the entire Node.
        {
            let _writer = n.write_lock();
            let pin = n.routes().try_pin(None, &ctx, &p, 41, &items).unwrap();
            assert_eq!(pin.read(&ctx, &p).unwrap()[2].id, "j1");
            assert!(n.routes().try_pin(None, &ctx, &p, 42, &items).is_none());
            assert!(n
                .routes()
                .try_pin(None, &ctx, &Partition::new("other", 0), 41, &items)
                .is_none());
        }
        let epoch = n.pin_reads(&ctx, &p, 41, &items).unwrap();
        assert_eq!(epoch.files.len(), 2);
        assert_eq!(counters(), before);
        let mut bad = items;
        bad[3].expected_id = "j1";
        assert!(window.read_checked(&ctx, 41, &bad).unwrap_err().is(Kind::Conflict));
        assert!(n.read_at_checked(&ctx, &p, 41, &bad).unwrap_err().is(Kind::Conflict));
        assert_eq!(counters(), before);
        assert!(n.read_at_checked(&ctx, &p, 40, &items).unwrap_err().is(Kind::Invalid));
        let (cancelled, cancel) = Context::with_cancel();
        let interrupted = n.pin_reads(&cancelled, &p, 41, &items).unwrap();
        cancel.cancel();
        assert!(interrupted.read(&cancelled, &p).is_err());
        n.retain(&ctx, &[(p.clone(), 2)].into()).unwrap();
        assert!(n.routes().try_pin(None, &ctx, &p, 41, &items).is_none());
        assert!(n.read_at_checked(&ctx, &p, 41, &items).unwrap_err().is(Kind::Expired));
        n.retain(&ctx, &[(p.clone(), 41)].into()).unwrap();
        assert!(n.read_lock().seg().unwrap().ids.is_empty());
        assert!(n.read_at_checked(&ctx, &p, 41, &items).unwrap_err().is(Kind::Expired));
        let records = epoch.read(&ctx, &p).unwrap();
        assert_eq!(window.read_checked(&ctx, 41, &items).unwrap().unwrap(), records);
        assert_eq!(records.iter().map(|r| r.offset).collect::<Vec<_>>(), [40, 31, 1, 31]);
        n.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Positional outcomes are valid only after a successful segmented batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitSlot {
    Fresh(i64),
    Duplicate(i64),
}
impl CommitSlot {
    fn offset(self) -> i64 {
        match self {
            Self::Fresh(o) | Self::Duplicate(o) => o,
        }
    }
}
#[cfg(feature = "codec-probe")]
impl Node {
    /// Experimental segmented-only borrowed input. The caller owns the slots
    /// and must discard them on error, including ambiguous durability errors.
    /// The node performs the normal ID, key, value and partition checks.
    pub fn publish_verified_slice(
        &self,
        ctx: &Context,
        items: &[Publication],
        slots: &mut [CommitSlot],
    ) -> NodeResult<()> {
        if items.is_empty() || items.len() != slots.len() {
            return Err(invalid());
        }
        if items.len() > 1024 {
            return Err(limit());
        }
        let mut n = self.write_lock();
        if n.closed {
            return Err(closed());
        }
        if n.segments.is_none() {
            return Err(invalid());
        }
        n.with_log(|n, log| n.batch_receipts(log, ctx, items, |_, _, _| Ok(()), Some(slots)))
            .map(|_| ())
    }
}

#[cfg(feature = "codec-probe")]
mod chained {
    use super::*;
    use dostoevsky_format::sha256;
    pub struct VerifiedPublication {
        inner: Publication,
        hash: [u8; 32],
    }
    impl std::borrow::Borrow<Publication> for VerifiedPublication {
        fn borrow(&self) -> &Publication {
            &self.inner
        }
    }
    impl PublicationSource for VerifiedPublication {
        fn entry(&self) -> Entry<'_> {
            self.inner.entry()
        }
    }
    impl PublicationSource for Entry<'_> {
        fn entry(&self) -> Entry<'_> {
            *self
        }
    }
    #[derive(Default)]
    pub struct SealedBatch {
        data: Vec<u8>,
        items: Vec<Span>,
        scratch: String,
    }
    struct Span {
        start: usize,
        key_end: usize,
        id_end: usize,
        end: usize,
        digest: [u8; 32],
    }
    impl SealedBatch {
        pub fn clear(&mut self) {
            self.data.clear();
            self.items.clear();
            self.scratch.clear()
        }
        pub fn len(&self) -> usize {
            self.items.len()
        }
        pub fn is_empty(&self) -> bool {
            self.items.is_empty()
        }
        pub fn arena_len(&self) -> usize {
            self.data.len()
        }
        pub fn seal_into(
            &mut self,
            key: &str,
            value: &[u8],
            body_start: usize,
            expected: Option<[u8; 32]>,
            name: impl FnOnce([u8; 32], &mut String),
        ) -> NodeResult<()> {
            if self.len() >= 1024 || key.len() > 4096 || value.len() > crate::node::MAX_VALUE {
                return Err(limit());
            }
            let mut h = sha256::Hasher::accelerated();
            h.write(value.get(body_start..).ok_or_else(invalid)?);
            let digest = h.sum();
            if expected.is_some_and(|x| x != digest) {
                return Err(conflict());
            }
            self.scratch.clear();
            name(digest, &mut self.scratch);
            if self.scratch.is_empty() || self.scratch.len() > 256 {
                return Err(invalid());
            }
            let start = self.data.len();
            let key_end = start + key.len();
            let id_end = key_end + self.scratch.len();
            let end = id_end + value.len();
            if end > MAX_FRAME {
                return Err(limit());
            }
            self.data.extend_from_slice(key.as_bytes());
            self.data.extend_from_slice(self.scratch.as_bytes());
            self.data.extend_from_slice(value);
            self.items.push(Span {
                start,
                key_end,
                id_end,
                end,
                digest,
            });
            Ok(())
        }
        pub fn rows(&self) -> impl ExactSizeIterator<Item = (&str, &str, &[u8], [u8; 32])> {
            self.items.iter().map(|p| {
                (
                    std::str::from_utf8(&self.data[p.start..p.key_end]).expect("copied str"),
                    std::str::from_utf8(&self.data[p.key_end..p.id_end]).expect("copied str"),
                    &self.data[p.id_end..p.end],
                    p.digest,
                )
            })
        }
    }
    impl VerifiedPublication {
        pub fn seal(
            topic: &str,
            key: String,
            value: Vec<u8>,
            body_start: usize,
            expected: Option<[u8; 32]>,
            name: impl FnOnce([u8; 32]) -> String,
        ) -> NodeResult<Self> {
            let body = value.get(body_start..).ok_or_else(invalid)?;
            let mut h = sha256::Hasher::accelerated();
            h.write(body);
            let hash = h.sum();
            if expected.is_some_and(|e| e != hash) {
                return Err(conflict());
            }
            let id = name(hash);
            if id.is_empty() {
                return Err(invalid());
            }
            Ok(Self {
                inner: Publication {
                    topic: topic.into(),
                    message: crate::node::Message {
                        key,
                        id,
                        value: Some(value),
                    },
                },
                hash,
            })
        }
        pub fn digest(&self) -> [u8; 32] {
            self.hash
        }
        pub fn message(&self) -> &crate::node::Message {
            &self.inner.message
        }
        pub fn into_publication(self) -> Publication {
            self.inner
        }
    }
    pub struct RecordRef<'a> {
        pub offset: u64,
        pub key: &'a str,
        pub id: &'a str,
        pub value: &'a [u8],
    }
    impl RecordRef<'_> {
        fn advance(&self, prev: [u8; 32]) -> [u8; 32] {
            let mut h = sha256::Hasher::accelerated();
            h.write(&prev);
            h.write(&self.offset.to_be_bytes());
            for field in [self.key.as_bytes(), self.id.as_bytes(), self.value] {
                h.write(&(field.len() as u32).to_be_bytes());
                h.write(field);
            }
            h.sum()
        }
    }
    pub struct BatchCommitSummary {
        pub prev_head: u64,
        pub prev_chain: [u8; 32],
        pub new_head: u64,
        pub committed_chain: [u8; 32],
    }
    impl Node {
        /// Single-owner experiment. Caller supplies its verified projection cut.
        /// Only fresh slots have intermediate chains. Discard all scratch on error.
        pub fn publish_chained(
            &self,
            ctx: &Context,
            base: (u64, [u8; 32]),
            items: &[VerifiedPublication],
            slots: &mut [CommitSlot],
            chains: &mut [[u8; 32]],
        ) -> NodeResult<BatchCommitSummary> {
            self.publish_source(ctx, base, items, slots, chains)
        }
        pub fn publish_arena(
            &self,
            ctx: &Context,
            base: (u64, [u8; 32]),
            topic: &str,
            batch: &SealedBatch,
            slots: &mut [CommitSlot],
            chains: &mut [[u8; 32]],
        ) -> NodeResult<BatchCommitSummary> {
            let items = batch
                .rows()
                .map(|(key, id, value, _)| Entry {
                    topic,
                    key,
                    id,
                    value: Some(value),
                })
                .collect::<Vec<_>>();
            self.publish_source(ctx, base, &items, slots, chains)
        }
        fn publish_source<T: PublicationSource>(
            &self,
            ctx: &Context,
            base: (u64, [u8; 32]),
            items: &[T],
            slots: &mut [CommitSlot],
            chains: &mut [[u8; 32]],
        ) -> NodeResult<BatchCommitSummary> {
            if items.is_empty() || items.len() > 1024 || slots.len() != items.len() || chains.len() != items.len() {
                return Err(invalid());
            }
            let mut n = self.write_lock();
            if n.closed {
                return Err(closed());
            }
            if n.segments.is_none() {
                return Err(invalid());
            }
            n.with_log(|n, log| {
                let first = items[0].entry();
                let p = n.partition(first.topic, first.key)?;
                for item in &items[1..] {
                    let e = item.entry();
                    if n.partition(e.topic, e.key)? != p {
                        return Err(invalid());
                    }
                }
                let head = log
                    .state
                    .pid(&p.key())
                    .and_then(|pid| log.state.part(pid))
                    .map_or(0, |ps| ps.next);
                if head < 0 || head as u64 != base.0 {
                    return Err(conflict());
                }
                let (mut next, mut chain) = base;
                n.batch_receipts(
                    log,
                    ctx,
                    items,
                    |i, offset, publi| {
                        if offset != next {
                            return Err(conflict());
                        }
                        let m = publi;
                        chain = RecordRef {
                            offset,
                            key: m.key,
                            id: m.id,
                            value: m.value.ok_or_else(invalid)?,
                        }
                        .advance(chain);
                        chains[i] = chain;
                        next += 1;
                        Ok(())
                    },
                    Some(slots),
                )?;
                Ok(BatchCommitSummary {
                    prev_head: base.0,
                    prev_chain: base.1,
                    new_head: next,
                    committed_chain: chain,
                })
            })
        }
    }
}
#[cfg(feature = "codec-probe")]
pub use chained::{BatchCommitSummary, RecordRef, SealedBatch, VerifiedPublication};
#[cfg(feature = "codec-probe")]
impl From<VerifiedPublication> for Publication {
    fn from(item: VerifiedPublication) -> Self {
        item.into_publication()
    }
}
