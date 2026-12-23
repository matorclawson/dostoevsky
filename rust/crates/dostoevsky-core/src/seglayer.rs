//! Mirrors `seglayer.go`, with the parts of `idfilter.go` and `admission.go` that act on it: the segmented store's
//! files. A log is a directory of segments `seg-<16 hex digits>.log`, numbered from 1 without gaps. Each begins
//! with a 16-byte header and a checkpoint, so each can be read on its own. The highest is the active one and is
//! appended to; the others are sealed and never change. Beside a sealed segment lie two hints that can always be
//! rebuilt from it: its index (`.idx`) and the filter of its message IDs (`.bloom`).
//!
//! Three things are shaped differently from Go, and none changes what is written or answered:
//! - Go reaches the file system through an interface (`fsys`) that its tests replace to make writes fail. Here the
//!   calls are the standard library's, and the named points (`segment.write`, `segment.sync`,
//!   `workflow.mid_append`) are where a test makes them fail.
//! - Go guards the list of sealed segments, the index cache and the pins with a mutex, and loads cold indexes
//!   under a second one. Here the log is one value with exclusive access; the node that owns it supplies the
//!   locking.
//! - Go writes a sealed segment's index file in the background when the engine asks for that (`sealAsync`) and
//!   waits for it on close. Here it is written before `roll` returns, as Go does with `sealAsync` off.

mod directory;
mod packed;
#[cfg(all(feature = "sealed-zstd", feature = "sealed-lz4"))]
#[doc(hidden)]
pub fn encode_index_page(lz4: bool, src: &[u8; 4096], out: &mut [u8; 8192]) -> io::Result<usize> {
    let n = packed::codec::encode(lz4, src, out)?;
    if n == 0 || n > out.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n)
}
#[cfg(all(feature = "sealed-zstd", feature = "sealed-lz4"))]
#[doc(hidden)]
pub fn decode_index_page(lz4: bool, src: &[u8], out: &mut [u8; 4096]) -> io::Result<()> {
    if packed::codec::inflate(lz4, src, out)? != out.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
#[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
pub mod probe;
use crate::admission::IndexFrequency;
use crate::errors::{named, renamed};
use crate::journal::join;
use crate::journal::Truncation;
use crate::logstate::{LogError, LogState};
use crate::replay::{Applied, ReplayError, Replayer};
use crate::seam;
use crate::sync::{sync_file, sync_journal_data};
use dostoevsky_format::checkpoint3::{append_checkpoint3, Checkpoint3, CheckpointError, F3_CP_BEGIN};
use dostoevsky_format::crc32c;
use dostoevsky_format::frame3::{
    parse_record3, read_frame3, Frame3Error, Record3, F3_RECORD, FRAME3_HEADER, FRAME3_MAX,
};
use dostoevsky_format::idfilter::{
    filter_name, make_id_filter, mix_filter_hash, IdFilter, FILTER_CACHE_BYTES, MAX_FILTER_BYTES,
};
use dostoevsky_format::segindex::{
    decode_seg_index, decode_sparse_part, encode_seg_index, id_hash, idx_name, IdxFooterInfo, IdxPart, SegIndex,
};
pub(crate) use packed::{Sealed, Source};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub const SEG_HEADER_SIZE: usize = 16;
pub const SEG_SIGNATURE: &[u8; 8] = b"DOST0003";
pub const SEG_VERSION: u16 = 3;
/// The version of a segment that is written to its full length while it is the active one. Its frames, its start
/// checkpoint and every position in it are version 3's; what differs is how its end is found. Go does not have it
/// and refuses it by this number.
pub const SEG_VERSION_FULL: u16 = 4;
/// What the end of a full-length segment holds: two blocks, each with one mark slot at its start.
pub const MARK_AREA: i64 = 2 * MARK_BLOCK;
const MARK_BLOCK: i64 = 4096;
const MARK_SIZE: usize = 32;
const MARK_SIGNATURE: &[u8; 8] = b"DOSTMARK";

/// How much room for frames a full-length segment is made with, after its start checkpoint: the rollover target
/// and the largest write that may begin just below it. Tests lower it.
pub static FULL_TAIL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(13 << 20);

/// How many bytes of frames the active segment of a version 4 log holds before its successor's file is made
/// ahead, by a thread of its own. Tests lower it.
pub static SPARE_AFTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(4 << 20);
/// How much larger than the present one the start checkpoint of the next segment may be for the file made ahead
/// still to do.
const SPARE_SLACK: i64 = 1 << 20;

/// A file of zeros, synced, made ahead to become segment `id`.
#[derive(Debug)]
struct Spare {
    id: u64,
    file: File,
    path: PathBuf,
    size: i64,
}

/// What the log and the thread that makes a segment ahead share.
#[derive(Debug, Default)]
struct Ahead {
    /// The segment whose file is being made or is ready; zero for none. A thread that finishes a file nobody
    /// wants any more removes it.
    wanted: u64,
    ready: Option<Spare>,
}

/// When a full-length segment's mark is moved past a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkWhen {
    /// After the write's sync, in a sync of its own, before the write is reported: two syncs a write. Nothing
    /// that version 3 refuses goes unseen.
    #[default]
    Before,
    /// With the next write, in that write's sync: one sync a write. Loss of the last write, or damage to it, goes
    /// unseen until a write follows it or [`SegLog::mark_now`] is called.
    Trailing,
}

/// How far the data that was reported as written reaches in a full-length segment, and the body check of the last
/// frame before that place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    /// Which of two marks is the newer one. Never zero.
    pub(crate) seq: u64,
    pub(crate) end: i64,
    pub(crate) last_crc: u32,
}

impl Mark {
    /// The slot's 32 bytes. They begin with a signature that no frame header can be: read as a frame's length it
    /// is far beyond the largest frame.
    pub(crate) fn encode(&self) -> [u8; MARK_SIZE] {
        let mut b = [0u8; MARK_SIZE];
        b[..8].copy_from_slice(MARK_SIGNATURE);
        b[8..16].copy_from_slice(&self.seq.to_le_bytes());
        b[16..24].copy_from_slice(&(self.end as u64).to_le_bytes());
        b[24..28].copy_from_slice(&self.last_crc.to_le_bytes());
        let check = crc32c::checksum(&b[..28]);
        b[28..].copy_from_slice(&check.to_le_bytes());
        b
    }

    pub(crate) fn decode(b: &[u8]) -> Option<Mark> {
        if b.len() < MARK_SIZE || &b[..8] != MARK_SIGNATURE || le32(&b[28..]) != crc32c::checksum(&b[..28]) {
            return None;
        }
        let mark = Mark {
            seq: le64(&b[8..]),
            end: le64(&b[16..]) as i64,
            last_crc: le32(&b[24..]),
        };
        (mark.seq != 0).then_some(mark)
    }

    /// Where the mark numbered `seq` lies in a segment whose data may reach `limit`: the two slots take turns, so
    /// that a write that tears one leaves the other whole.
    fn slot(seq: u64, limit: i64) -> u64 {
        (limit + (seq % 2) as i64 * MARK_BLOCK) as u64
    }
}

/// The newest mark of a file of `size` bytes that could be a full-length segment, and how far its data may
/// reach. `None` for a file that has no whole mark where a full-length segment keeps its two.
fn read_marks(file: &File, size: i64) -> io::Result<Option<(Mark, i64)>> {
    let limit = size - MARK_AREA;
    if limit < SEG_HEADER_SIZE as i64 || size % MARK_BLOCK != 0 {
        return Ok(None);
    }
    let mut newest: Option<Mark> = None;
    for seq in 0..2 {
        let mut b = [0u8; MARK_SIZE];
        if read_full_at(file, &mut b, Mark::slot(seq, limit))? != MARK_SIZE {
            continue;
        }
        let Some(mark) = Mark::decode(&b) else { continue };
        let in_place = mark.seq % 2 == seq && (SEG_HEADER_SIZE as i64..=limit).contains(&mark.end);
        if in_place && newest.is_none_or(|n| mark.seq > n.seq) {
            newest = Some(mark);
        }
    }
    Ok(newest.map(|mark| (mark, limit)))
}

/// One past the last byte of `from..to` that is not zero, or `from` when all of them are zero.
fn end_of_remains(file: &File, from: i64, to: i64) -> io::Result<i64> {
    let mut buf = vec![0u8; 256 << 10];
    let (mut at, mut last) = (from, from);
    while at < to {
        let want = ((to - at) as usize).min(buf.len());
        let n = read_full_at(file, &mut buf[..want], at as u64)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(i) = buf[..n].iter().rposition(|b| *b != 0) {
            last = at + i as i64 + 1;
        }
        at += n as i64;
    }
    Ok(last)
}

fn write_zeros(file: &File, from: i64, to: i64) -> io::Result<()> {
    let buf = vec![0u8; 256 << 10];
    let mut at = from;
    while at < to {
        let n = ((to - at) as usize).min(buf.len());
        file.write_all_at(&buf[..n], at as u64)?;
        at += n as i64;
    }
    Ok(())
}
/// How many sealed segments' filters are read at the same time when a lookup finds them not in memory. The reads
/// wait for the disk, not for a processor, so there are more of them than processors.
const FILTER_READERS: usize = 8;
/// How many sealed segments' indexes the cache holds at most.
pub const IDX_CACHE_SIZE: usize = 32;
/// The bytes of ID tables the index cache may hold.
const IDX_CACHE_ID_BYTES: usize = 8 << 20;
/// What index admission sets aside from that for its sketch. Go's `frequencyCharge`.
const FREQUENCY_CHARGE: usize = 1152;

/// How much of a segment a scan reads at a time. Go's `replayChunk`, a variable its tests lower.
pub static REPLAY_CHUNK: AtomicUsize = AtomicUsize::new(1 << 20);

pub fn seg_name(id: u64) -> String {
    format!("seg-{id:016x}.log")
}

pub fn seg_tmp_name(id: u64) -> String {
    format!("seg-{id:016x}.tmp")
}

/// The name of a segment's file while it is made ahead of its roll: zeros only. It is a temporary name of the
/// log like [`seg_tmp_name`], so opening removes one that was left, and it is not that name, so a roll that
/// does not use the file can make its own.
pub fn seg_spare_name(id: u64) -> String {
    format!("seg-{id:016x}.spare.tmp")
}

/// The ID in a segment's file name: `seg-`, sixteen lowercase hex digits, `.log`, and not zero.
pub fn parse_seg_name(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("seg-")?.strip_suffix(".log")?;
    if hex.len() != 16 || !hex.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().filter(|id| *id != 0)
}

pub fn seg_header() -> Vec<u8> {
    seg_header_of(SEG_VERSION)
}

fn seg_header_of(version: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(SEG_HEADER_SIZE);
    h.extend_from_slice(SEG_SIGNATURE);
    h.extend_from_slice(&version.to_le_bytes());
    h.extend_from_slice(&0u16.to_le_bytes());
    let check = crc32c::checksum(&h);
    h.extend_from_slice(&check.to_le_bytes());
    h
}

/// Go's `checkSegHeader`; the error is its text.
pub fn check_seg_header(h: &[u8]) -> std::result::Result<(), String> {
    match seg_header_version(h)? {
        SEG_VERSION => Ok(()),
        version => Err(format!("segment format version {version}, expected {SEG_VERSION}")),
    }
}

/// The version a segment header names, 3 or 4, with every other check of [`check_seg_header`].
pub fn seg_header_version(h: &[u8]) -> std::result::Result<u16, String> {
    if h.len() < SEG_HEADER_SIZE || &h[..8] != SEG_SIGNATURE {
        return Err("not a segment header".into());
    }
    if le32(&h[12..]) != crc32c::checksum(&h[..12]) {
        return Err("segment header check failed".into());
    }
    let version = u16::from_le_bytes([h[8], h[9]]);
    if version != SEG_VERSION && version != SEG_VERSION_FULL {
        return Err(format!("segment format version {version}, expected {SEG_VERSION}"));
    }
    let flags = u16::from_le_bytes([h[10], h[11]]);
    if flags != 0 {
        return Err(format!("segment flags {flags:#x}"));
    }
    Ok(version)
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().expect("eight bytes"))
}

/// Go's `CorruptLogError`: a committed segment that does not verify. `offset` is negative when the fault is not at
/// a place in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptLogError {
    pub segment: u64,
    pub offset: i64,
    pub reason: String,
}

const CORRUPT_LOG: &str = "dostoevsky: the log is corrupt: a committed segment failed validation";
const UNCERTAIN: &str = "dostoevsky: the log fenced itself: durability of the last step is uncertain";

impl std::fmt::Display for CorruptLogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.offset < 0 {
            write!(f, "{CORRUPT_LOG}: segment {}: {}", self.segment, self.reason)
        } else {
            write!(
                f,
                "{CORRUPT_LOG}: segment {} at offset {}: {}",
                self.segment, self.offset, self.reason
            )
        }
    }
}

#[derive(Debug)]
pub enum SegError {
    /// The system refused something.
    Io(io::Error),
    /// A test's point fired.
    Injected(seam::Injected),
    /// Go's `ErrCorruptLog`.
    Corrupt(CorruptLogError),
    /// Go's `ErrCorruptLog` with other words after it, or with none.
    CorruptLog(String),
    /// Go's `errSegUncertain`: a new segment was renamed into place and the directory could not be synced, so
    /// whether the segment survives a crash is not known.
    Uncertain(String),
    /// "segment write: " and the cause.
    Write(Box<SegError>),
    Frame(Frame3Error),
    Checkpoint(CheckpointError),
    Log(LogError),
    /// Go's `errIdxInvalid`, with what follows it.
    IdxInvalid(String),
    /// Go's `errSegNotFound`.
    NotFound,
    /// Go's `errSegGone`.
    Gone,
    /// "segment log not started" and "segment log already started".
    NotStarted,
    AlreadyStarted,
    /// The record callback of a scan refused a record; the error is the callback's own.
    Callback(String),
    /// An earlier write or roll failed, and the log refuses writes until it is opened again. The error is the
    /// one that failed, as Go returns the same error again.
    Failed(Arc<SegError>),
}

impl SegError {
    /// The error itself, or the one a refused write repeats.
    pub fn root(&self) -> &SegError {
        match self {
            SegError::Failed(e) => e.root(),
            SegError::Write(e) => e.root(),
            other => other,
        }
    }
}

impl std::fmt::Display for SegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SegError::Io(e) => f.write_str(&crate::errors::go_io_text(e)),
            SegError::Injected(e) => e.fmt(f),
            SegError::Corrupt(e) => e.fmt(f),
            SegError::CorruptLog(what) if what.is_empty() => f.write_str(CORRUPT_LOG),
            SegError::CorruptLog(what) => write!(f, "{CORRUPT_LOG}: {what}"),
            SegError::Uncertain(why) => write!(f, "{UNCERTAIN}: {why}"),
            SegError::Write(e) => write!(f, "segment write: {e}"),
            SegError::Frame(e) => e.fmt(f),
            SegError::Checkpoint(e) => e.fmt(f),
            SegError::Log(e) => e.fmt(f),
            SegError::IdxInvalid(what) if what.is_empty() => f.write_str("idx file invalid"),
            SegError::IdxInvalid(what) => write!(f, "idx file invalid: {what}"),
            SegError::NotFound => f.write_str("segment log: no such record"),
            SegError::Gone => f.write_str("segment log: the segment was retired"),
            SegError::NotStarted => f.write_str("segment log not started"),
            SegError::AlreadyStarted => f.write_str("segment log already started"),
            SegError::Callback(why) => f.write_str(why),
            SegError::Failed(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SegError {}

impl From<io::Error> for SegError {
    fn from(e: io::Error) -> SegError {
        SegError::Io(e)
    }
}

impl From<LogError> for SegError {
    fn from(e: LogError) -> SegError {
        SegError::Log(e)
    }
}

pub type Result<T> = std::result::Result<T, SegError>;

/// Go's `ErrCorruptLog` followed by `what`.
pub fn corrupt_log(what: impl Into<String>) -> SegError {
    SegError::CorruptLog(what.into())
}

pub(crate) fn corrupt<T>(segment: u64, offset: i64, reason: impl std::fmt::Display) -> Result<T> {
    Err(SegError::Corrupt(CorruptLogError {
        segment,
        offset,
        reason: reason.to_string(),
    }))
}

/// An open segment.
#[derive(Debug)]
pub struct Segment {
    /// Where the frames after the start checkpoint begin.
    pub(crate) data_start: i64,
    /// What a scan cut off the end.
    pub(crate) torn: Truncation,
    file: File,
    /// The path the file was opened by, which the errors of its syncs name.
    path: PathBuf,
    pub(crate) id: u64,
    /// The logical end: where the next append goes.
    pub(crate) end: i64,
    /// The position of the last frame and the body check it carries: what an index file records.
    pub(crate) last_pos: i64,
    pub(crate) last_crc: u32,
    /// The version its header names.
    pub(crate) version: u16,
    /// Set for a segment that has its full length: the active segment of a version 4 log.
    pub(crate) full: Option<Full>,
}

/// What a segment that has its full length knows beside its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Full {
    /// How far the data may reach: where the two mark blocks begin.
    pub(crate) limit: i64,
    /// The number of the newest mark on disk.
    pub(crate) seq: u64,
    /// The end that mark names.
    pub(crate) marked: i64,
    pub(crate) when: MarkWhen,
}

/// The position and body check of the last frame in `frames`, which start at `base` in their file. Whole frames
/// only, and at least one. Go's `lastFrameOf`.
pub fn last_frame_of(frames: &[u8], base: i64) -> std::result::Result<(i64, u32), Frame3Error> {
    let (mut at, mut pos, mut crc) = (0, 0, 0);
    while at < frames.len() {
        if frames.len() - at < FRAME3_HEADER {
            return Err(Frame3Error::Short);
        }
        let n = le32(&frames[at..]) as usize;
        if n > FRAME3_MAX || at + FRAME3_HEADER + n > frames.len() {
            return Err(Frame3Error::Short);
        }
        (pos, crc) = (base + at as i64, le32(&frames[at + 10..]));
        at += FRAME3_HEADER + n;
    }
    if at == 0 {
        return Err(Frame3Error::Short);
    }
    Ok((pos, crc))
}

/// What a store's `FORMAT` file says of it. A store without the file is version 3, as every store was before the
/// file existed, and Go and older Rust never see one beside segments they can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreFormat {
    /// Version 4: the active segment has its full length.
    Full,
    /// A migration from version 3 to version 4 was begun and has not finished. Only the migration opens it.
    Migrating,
    Packed,
    Lz4,
}

const FORMAT_SIGNATURE: &[u8; 8] = b"DOSTFMT\n";
pub(crate) const FORMAT_SIZE: usize = 16;

/// The bytes of `FORMAT`: the signature, the version, whether the store is on its way there, and a check of the
/// twelve bytes before it.
pub(crate) fn format_bytes(format: StoreFormat) -> [u8; FORMAT_SIZE] {
    let mut b = [0u8; FORMAT_SIZE];
    b[..8].copy_from_slice(FORMAT_SIGNATURE);
    b[8..10].copy_from_slice(
        &(if format == StoreFormat::Packed {
            5u16
        } else if format == StoreFormat::Lz4 {
            6u16
        } else {
            SEG_VERSION_FULL
        })
        .to_le_bytes(),
    );
    b[10..12].copy_from_slice(&u16::from(format == StoreFormat::Migrating).to_le_bytes());
    let check = crc32c::checksum(&b[..12]);
    b[12..].copy_from_slice(&check.to_le_bytes());
    b
}

/// Reads `FORMAT` in the segment directory `dir`. No file is no error: the store is version 3. A file that is
/// not one of the supported formats is refused, because nothing else says which way the active segment's end is
/// found.
pub(crate) fn read_format(dir: &Path) -> Result<Option<StoreFormat>> {
    let path = join(dir, "FORMAT");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(named("open", &path, e).into()),
    };
    let mut b = [0u8; FORMAT_SIZE + 1];
    let n = read_full_at(&file, &mut b, 0).map_err(|e| named("read", &path, e))?;
    #[cfg(not(feature = "sealed-zstd"))]
    if b[..n] == format_bytes(StoreFormat::Packed) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "packed store requires the sealed-zstd feature",
        )
        .into());
    }
    #[cfg(not(feature = "sealed-lz4"))]
    if b[..n] == format_bytes(StoreFormat::Lz4) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "packed store requires the sealed-lz4 feature",
        )
        .into());
    }
    for format in [
        #[cfg(feature = "sealed-lz4")]
        StoreFormat::Lz4,
        StoreFormat::Full,
        StoreFormat::Migrating,
        #[cfg(feature = "sealed-zstd")]
        StoreFormat::Packed,
    ] {
        if b[..n] == format_bytes(format) {
            return Ok(Some(format));
        }
    }
    Err(corrupt_log("invalid FORMAT"))
}

/// Writes `FORMAT` in the segment directory `dir`, as `RANGE` is written: a temporary file, synced, renamed over
/// the old one, and the directory synced.
pub(crate) fn write_format(dir: &Path, format: StoreFormat) -> Result<()> {
    let tmp = join(dir, "FORMAT.tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| named("open", &tmp, e))?;
    let written = io::Write::write_all(&mut file, &format_bytes(format))
        .map_err(|e| named("write", &tmp, e))
        .and_then(|()| sync_file(&file, &tmp));
    crate::sync::closing(written, file, &tmp, false)?;
    let to = join(dir, "FORMAT");
    std::fs::rename(&tmp, &to).map_err(|e| renamed(&tmp, &to, e))?;
    Ok(sync_directory(dir)?)
}

/// The steps of [`migrate_to_full`], each durable before the next begins. A test stops after one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrationStep {
    /// `FORMAT` says a migration was begun.
    Begun,
    /// The active segment has its zeros and its mark, under a version 3 header.
    Filled,
    /// The active segment's header says version 4.
    Headed,
}

/// Where the whole frames of a segment stop, by their checks alone.
fn end_of_frames(file: &File, size: i64) -> io::Result<i64> {
    let mut reader = FrameReader::new(file, size, 0);
    let mut at = SEG_HEADER_SIZE as i64;
    while at < size {
        match reader.next(at) {
            Ok((_, _, n)) => at += n as i64,
            Err(NextError::Io(e)) => return Err(e),
            Err(NextError::Frame(_)) => break,
        }
    }
    Ok(at)
}

/// Cuts off what step 2 of a migration wrote after the frames of a segment whose header still says version 3:
/// zeros, and in the last two blocks perhaps a mark. A tail that is not that is left for the scan to judge.
fn cut_migration_zeros(file: &File, path: &Path) -> Result<()> {
    let size = file.metadata()?.len() as i64;
    let at = end_of_frames(file, size)?;
    let mut marks = size;
    if size - at >= MARK_AREA {
        marks -= MARK_AREA;
    }
    if size > at && end_of_remains(file, at, marks)? == at {
        file.set_len(at as u64).map_err(|e| named("truncate", path, e))?;
        sync_file(file, path)?;
    }
    Ok(())
}

/// Takes back a migration that [`migrate_to_full`] began and did not finish, and says whether there was one. The
/// store is version 3 again, byte for byte what it was: the active segment's header says 3, the zeros and marks
/// after its frames are cut off, and `FORMAT` is removed last, so that a run that stopped is done again. A store
/// that says 4 is not taken back: records may have been written to it since.
pub(crate) fn undo_migration(dir: &Path) -> Result<bool> {
    match read_format(dir)? {
        None => return Ok(false),
        Some(StoreFormat::Packed | StoreFormat::Lz4) => return Err(corrupt_log("compressed log cannot be migrated")),
        Some(StoreFormat::Full) => {
            let why = "FORMAT says version 4: a finished migration is not taken back; the way back is a backup";
            return Err(corrupt_log(why));
        }
        Some(StoreFormat::Migrating) => {}
    }
    let mut top = 0u64;
    for entry in crate::goos::read_dir(dir).map_err(io::Error::from)? {
        top = top.max(entry.name.to_str().and_then(parse_seg_name).unwrap_or(0));
    }
    if top != 0 {
        let path = join(dir, seg_name(top));
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        let mut header = [0u8; SEG_HEADER_SIZE];
        file.read_exact_at(&mut header, 0)?;
        if seg_header_version(&header) == Ok(SEG_VERSION_FULL) {
            file.write_all_at(&seg_header(), 0)
                .map_err(|e| named("write", &path, e))?;
            sync_file(&file, &path)?;
        }
        cut_migration_zeros(&file, &path)?;
    }
    let format = join(dir, "FORMAT");
    crate::journal::remove(&format)?;
    sync_directory(dir)?;
    Ok(true)
}

/// Makes the version 3 log in the segment directory `dir` a version 4 log, and says whether there was anything
/// to do. The caller holds the store's lock. No frame is copied or moved, and sealed segments are not touched:
/// they keep their version 3 headers and are read as such.
///
/// 1. `FORMAT` is written saying that a migration was begun. From here opening refuses the store, and running
///    this again goes on where it stopped.
/// 2. The active segment gets zeros from its end to its full length, and the mark blocks with a mark at that
///    end; one sync, the only one in the file's life in which its size changes.
/// 3. The header is overwritten with one that says version 4, and synced.
/// 4. `FORMAT` is written saying version 4.
///
/// A run that finds step 2 begun under a version 3 header cuts the zeros off again and does the step afresh: what
/// lay after the frames before step 1 was cut by the scan that precedes it, so zeros there are this function's.
pub(crate) fn migrate_to_full(dir: &Path, stop_after: Option<MigrationStep>) -> Result<bool> {
    let format = read_format(dir)?;
    if matches!(format, Some(StoreFormat::Packed | StoreFormat::Lz4)) {
        return Err(corrupt_log("compressed log cannot be migrated"));
    }
    if format == Some(StoreFormat::Full) {
        return Ok(false);
    }
    let mut top = 0u64;
    for entry in crate::goos::read_dir(dir).map_err(io::Error::from)? {
        top = top.max(entry.name.to_str().and_then(parse_seg_name).unwrap_or(0));
    }
    if top == 0 {
        return Err(SegError::NotStarted);
    }
    let path = join(dir, seg_name(top));
    if format.is_none() {
        // The scan every opening does: it cuts a torn tail and refuses what version 3 refuses.
        let (segment, _) = scan_segment_core(dir, top, true, None, None)?;
        if segment.version != SEG_VERSION {
            let why = "the newest segment is version 4 and the store has no FORMAT that says so";
            return corrupt(top, 0, why);
        }
        drop(segment);
        write_format(dir, StoreFormat::Migrating)?;
        if stop_after == Some(MigrationStep::Begun) {
            return Ok(true);
        }
    }
    let file = OpenOptions::new().read(true).write(true).open(&path)?;
    let mut header = [0u8; SEG_HEADER_SIZE];
    file.read_exact_at(&mut header, 0)?;
    let version = match seg_header_version(&header) {
        Ok(version) => version,
        Err(why) => return corrupt(top, 0, why),
    };
    if version == SEG_VERSION {
        cut_migration_zeros(&file, &path)?;
        drop(file);
        let (segment, _) = scan_segment_core(dir, top, true, None, None)?;
        let room = segment.data_start + FULL_TAIL.load(Ordering::Relaxed);
        let limit = (segment.end.max(room) + MARK_BLOCK - 1) / MARK_BLOCK * MARK_BLOCK;
        let mark = Mark {
            seq: 1,
            end: segment.end,
            last_crc: segment.last_crc,
        };
        write_zeros(&segment.file, segment.end, limit + MARK_AREA)
            .and_then(|()| segment.file.write_all_at(&mark.encode(), Mark::slot(mark.seq, limit)))
            .map_err(|e| named("write", &path, e))?;
        sync_file(&segment.file, &path)?;
        if stop_after == Some(MigrationStep::Filled) {
            return Ok(true);
        }
        segment
            .file
            .write_all_at(&seg_header_of(SEG_VERSION_FULL), 0)
            .map_err(|e| named("write", &path, e))?;
        sync_file(&segment.file, &path)?;
        if stop_after == Some(MigrationStep::Headed) {
            return Ok(true);
        }
    } else {
        drop(file);
    }
    // The store says 4 only once its active segment opens as a full-length one.
    let (segment, _) = scan_segment_core(dir, top, true, None, None)?;
    if !segment.is_full_length() {
        return corrupt(top, 0, "the newest segment was cut to its data and nothing follows it");
    }
    drop(segment);
    write_format(dir, StoreFormat::Full)?;
    Ok(true)
}

fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn sync_directory(dir: &Path) -> io::Result<()> {
    let opened = File::open(dir).map_err(|e| named("open", dir, e))?;
    crate::sync::closing(sync_file(&opened, dir), opened, dir, true)
}

/// Makes segment `id` with `cp` as its start checkpoint: written under a temporary name, synced, renamed into
/// place, and the directory synced. Go's `createSegment`.
/// With `room`, a segment of version 4 at its full length: zeros for `room` bytes of frames
/// after the start checkpoint, then the two mark blocks with the first mark, which names the end of the
/// checkpoint. All of it is written and synced under the temporary name, so the segment is whole when it appears.
pub(crate) fn create_segment(dir: &Path, id: u64, cp: &Checkpoint3, room: Option<(i64, MarkWhen)>) -> Result<Segment> {
    let mut cp = cp.clone();
    cp.segment = id;
    let version = if room.is_some() { SEG_VERSION_FULL } else { SEG_VERSION };
    let mut data = seg_header_of(version);
    append_checkpoint3(&mut data, &cp).map_err(SegError::Checkpoint)?;
    let (last_pos, last_crc) =
        last_frame_of(&data[SEG_HEADER_SIZE..], SEG_HEADER_SIZE as i64).map_err(SegError::Frame)?;
    let full = room.map(|(room, when)| Full {
        limit: (data.len() as i64 + room.max(0) + MARK_BLOCK - 1) / MARK_BLOCK * MARK_BLOCK,
        seq: 1,
        marked: data.len() as i64,
        when,
    });
    let (tmp, final_path) = (join(dir, seg_tmp_name(id)), join(dir, seg_name(id)));
    let file = create_new(&tmp)?;
    let filled = |file: &File| -> io::Result<()> {
        let Some(full) = full else { return Ok(()) };
        write_zeros(file, data.len() as i64, full.limit + MARK_AREA)?;
        let mark = Mark {
            seq: full.seq,
            end: full.marked,
            last_crc,
        };
        file.write_all_at(&mark.encode(), Mark::slot(mark.seq, full.limit))
    };
    let written = file
        .write_all_at(&data, 0)
        .and_then(|()| filled(&file))
        .map_err(|e| named("write", &tmp, e))
        .and_then(|()| sync_file(&file, &tmp))
        .and_then(|()| std::fs::rename(&tmp, &final_path).map_err(|e| renamed(&tmp, &final_path, e)));
    if let Err(e) = written {
        drop(file);
        let _ = crate::journal::remove(&tmp); // opening the log removes leftovers anyway
        return Err(e.into());
    }
    if let Err(e) = sync_directory(dir) {
        return Err(SegError::Uncertain(e.to_string()));
    }
    Ok(Segment {
        version,
        full,
        data_start: data.len() as i64,
        torn: Truncation::default(),
        file,
        // Go keeps the handle it wrote the segment through, whose name is the staging one.
        path: tmp,
        id,
        end: data.len() as i64,
        last_pos,
        last_crc,
    })
}

/// Makes a file of `size` zeros under the name of segment `id`'s spare, synced, and leaves it in `ahead` if the
/// log still wants it. A name that is taken is not this thread's file, and is left as it is: the roll then makes
/// the segment itself. Only a file this thread made is removed.
fn make_spare(dir: &Path, id: u64, size: i64, ahead: &std::sync::Mutex<Ahead>) {
    let path = join(dir, seg_spare_name(id));
    let Ok(file) = create_new(&path) else {
        return;
    };
    let made = write_zeros(&file, 0, size).and_then(|()| sync_file(&file, &path));
    let mut ahead = ahead.lock().unwrap_or_else(|e| e.into_inner());
    match made {
        Ok(()) if ahead.wanted == id => ahead.ready = Some(Spare { id, file, path, size }),
        _ => {
            drop(file);
            let _ = crate::journal::remove(&path);
        }
    }
}

/// Makes segment `id` of a version 4 log out of a file made ahead: the header, the start checkpoint and the
/// first mark overwrite its zeros, and one sync, with no new size to commit, makes it whole before it is renamed
/// into place. `None`, with the file removed, when the file has less than `room` bytes for frames after this
/// checkpoint.
fn adopt_spare(dir: &Path, spare: Spare, cp: &Checkpoint3, room: i64, when: MarkWhen) -> Result<Option<Segment>> {
    let Spare { id, file, path, size } = spare;
    let mut cp = cp.clone();
    cp.segment = id;
    let mut data = seg_header_of(SEG_VERSION_FULL);
    append_checkpoint3(&mut data, &cp).map_err(SegError::Checkpoint)?;
    let (last_pos, last_crc) =
        last_frame_of(&data[SEG_HEADER_SIZE..], SEG_HEADER_SIZE as i64).map_err(SegError::Frame)?;
    let full = Full {
        limit: size - MARK_AREA,
        seq: 1,
        marked: data.len() as i64,
        when,
    };
    if full.limit - full.marked < room {
        drop(file);
        let _ = crate::journal::remove(&path);
        return Ok(None);
    }
    let mark = Mark {
        seq: full.seq,
        end: full.marked,
        last_crc,
    };
    let final_path = join(dir, seg_name(id));
    let written = file
        .write_all_at(&data, 0)
        .and_then(|()| file.write_all_at(&mark.encode(), Mark::slot(mark.seq, full.limit)))
        .map_err(|e| named("write", &path, e))
        .and_then(|()| sync_file(&file, &path))
        .and_then(|()| std::fs::rename(&path, &final_path).map_err(|e| renamed(&path, &final_path, e)));
    if let Err(e) = written {
        drop(file);
        let _ = crate::journal::remove(&path);
        return Err(e.into());
    }
    if let Err(e) = sync_directory(dir) {
        return Err(SegError::Uncertain(e.to_string()));
    }
    Ok(Some(Segment {
        version: SEG_VERSION_FULL,
        full: Some(full),
        data_start: data.len() as i64,
        torn: Truncation::default(),
        file,
        path,
        id,
        end: data.len() as i64,
        last_pos,
        last_crc,
    }))
}

impl Segment {
    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    /// Closes the segment's file and reports what the close gave, where Go checks `seg.f.Close()`. The error
    /// names the operation and the path the file was opened by.
    pub(crate) fn close_checked(self) -> io::Result<()> {
        crate::sync::close_file(self.file, &self.path)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The logical end: where the next append goes.
    pub fn end(&self) -> i64 {
        self.end
    }

    /// Where the frames after the start checkpoint begin.
    pub fn data_start(&self) -> i64 {
        self.data_start
    }

    /// What a scan cut off the end.
    pub fn torn(&self) -> Truncation {
        self.torn
    }

    /// The position of the last frame and the body check it carries.
    pub fn last_frame(&self) -> (i64, u32) {
        (self.last_pos, self.last_crc)
    }

    /// Whether the segment has its full length: the active segment of a version 4 log.
    pub fn is_full_length(&self) -> bool {
        self.full.is_some()
    }

    /// Whether `bytes` more of frames have room. Always, in a segment that grows.
    pub fn fits(&self, bytes: usize) -> bool {
        self.full.is_none_or(|full| bytes as i64 <= full.limit - self.end)
    }

    /// Writes the mark for the present end into the slot whose turn it is. Not synced here.
    fn write_mark(&mut self) -> io::Result<()> {
        let Some(full) = self.full.as_mut() else { return Ok(()) };
        let mark = Mark {
            seq: full.seq + 1,
            end: self.end,
            last_crc: self.last_crc,
        };
        self.file
            .write_all_at(&mark.encode(), Mark::slot(mark.seq, full.limit))?;
        (full.seq, full.marked) = (mark.seq, mark.end);
        Ok(())
    }

    /// Moves the mark to the present end and syncs it, if it is not there. For a log whose marks trail its
    /// writes, once it has been idle.
    pub(crate) fn mark_now(&mut self) -> Result<()> {
        let write = |e: SegError| SegError::Write(Box::new(e));
        if self.full.is_none_or(|full| full.marked == self.end) {
            return Ok(());
        }
        seam::at("segment.write").map_err(|e| write(SegError::Injected(e)))?;
        self.write_mark().map_err(|e| write(e.into()))?;
        seam::at("segment.sync").map_err(|e| write(SegError::Injected(e)))?;
        sync_journal_data(&self.file, &self.path).map_err(|e| write(e.into()))
    }

    /// Cuts a full-length segment to its data, which seals it: from here it is byte for byte a version 3 segment
    /// but for the version in its header.
    fn cut(&mut self) -> io::Result<()> {
        if self.full.take().is_some() {
            self.file
                .set_len(self.end as u64)
                .map_err(|e| named("truncate", &self.path, e))?;
            sync_file(&self.file, &self.path)?;
        }
        Ok(())
    }

    /// Writes whole frames at the end and syncs them. Go's `segment.append`. Only the log calls it, so that a
    /// failure stops the log.
    ///
    /// In a full-length segment the frames overwrite zeros, so the sync has no new size to commit. The mark is
    /// never on disk before the data it covers: it is written after the frames' sync and synced by itself
    /// ([`MarkWhen::Before`]), or the mark of the write before goes with this write ([`MarkWhen::Trailing`]).
    pub(crate) fn append(&mut self, frames: &[u8]) -> Result<()> {
        let write = |e: SegError| SegError::Write(Box::new(e));
        let (last_pos, last_crc) = last_frame_of(frames, self.end).map_err(|e| write(SegError::Frame(e)))?;
        if !self.fits(frames.len()) {
            let full = io::Error::other("the segment has no room for the frames");
            return Err(write(named("write", &self.path, full).into()));
        }
        if self
            .full
            .is_some_and(|full| full.when == MarkWhen::Trailing && full.marked != self.end)
        {
            self.write_mark().map_err(|e| write(e.into()))?;
        }
        if seam::due("workflow.mid_append") {
            // Half of the bytes reach the file, and then the point fires.
            self.file
                .write_all_at(&frames[..frames.len() / 2], self.end as u64)
                .map_err(|e| write(e.into()))?;
            seam::fire("workflow.mid_append").map_err(|e| write(SegError::Injected(e)))?;
        }
        seam::at("segment.write").map_err(|e| write(SegError::Injected(e)))?;
        self.file
            .write_all_at(frames, self.end as u64)
            .map_err(|e| write(e.into()))?;
        seam::at("segment.sync").map_err(|e| write(SegError::Injected(e)))?;
        sync_journal_data(&self.file, &self.path).map_err(|e| write(e.into()))?;
        self.end += frames.len() as i64;
        (self.last_pos, self.last_crc) = (last_pos, last_crc);
        if self.full.is_some_and(|full| full.when == MarkWhen::Before) {
            self.mark_now()?;
        }
        Ok(())
    }
}

pub(crate) fn read_full_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match file.read_at(&mut buf[done..], at + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

pub(crate) enum NextError {
    Frame(Frame3Error),
    Io(io::Error),
}

impl std::fmt::Display for NextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NextError::Frame(e) => e.fmt(f),
            NextError::Io(e) => e.fmt(f),
        }
    }
}

/// Reads frames through a buffer. Go's `frameReader`.
pub(crate) struct FrameReader<'f> {
    file: &'f dyn Source,
    size: i64,
    pub(crate) buf: Vec<u8>,
    buf_at: i64,
    /// Zero for [`REPLAY_CHUNK`].
    chunk: usize,
    point: bool,
}

impl<'f> FrameReader<'f> {
    pub(crate) fn new(file: &'f dyn Source, size: i64, chunk: usize) -> FrameReader<'f> {
        FrameReader {
            file,
            size,
            buf: Vec::new(),
            buf_at: 0,
            chunk,
            point: false,
        }
    }

    fn chunk(&self) -> usize {
        match self.chunk {
            0 => REPLAY_CHUNK.load(Ordering::Relaxed),
            n => n,
        }
    }

    fn fill(&mut self, off: i64, want: usize) -> std::result::Result<(), NextError> {
        let want = (want as i64).min(self.size - off).max(0) as usize;
        self.buf.resize(want, 0);
        self.buf_at = off;
        match self.file.read_logical(&mut self.buf, off as u64) {
            Ok(n) if n == want => Ok(()),
            Ok(_) => {
                self.buf.clear();
                Err(NextError::Io(io::ErrorKind::UnexpectedEof.into()))
            }
            Err(e) => {
                self.buf.clear();
                Err(NextError::Io(e))
            }
        }
    }

    /// The frame at `off`: its type, where its body lies in the buffer, and its whole length.
    pub(crate) fn next(&mut self, off: i64) -> std::result::Result<(u8, Range<usize>, usize), NextError> {
        if off < self.buf_at || off >= self.buf_at + self.buf.len() as i64 {
            self.fill(
                off,
                if self.point {
                    self.file.first_chunk(off as u64, self.chunk())
                } else {
                    self.chunk()
                },
            )?;
        }
        let from = (off - self.buf_at) as usize;
        let mut read = read_frame3(&self.buf[from..]).map(|(typ, _, n)| (typ, n));
        if read == Err(Frame3Error::Short) && self.buf_at + (self.buf.len() as i64) < self.size {
            let mut want = FRAME3_HEADER;
            let have = self.buf.len() - from;
            if have >= FRAME3_HEADER {
                want += le32(&self.buf[from..]) as usize;
            } else {
                // Not even the header is in the buffer: read it first, to learn the length.
                self.fill(off, FRAME3_HEADER)?;
                match read_frame3(&self.buf).map(|(typ, _, n)| (typ, n)) {
                    Err(Frame3Error::Short) => {}
                    other => return self.located(0, other),
                }
                if self.buf.len() < FRAME3_HEADER {
                    return Err(NextError::Frame(Frame3Error::Short));
                }
                want += le32(&self.buf) as usize;
            }
            self.fill(off, self.chunk().max(want))?;
            read = read_frame3(&self.buf).map(|(typ, _, n)| (typ, n));
            return self.located(0, read);
        }
        self.located(from, read)
    }

    fn located(
        &self,
        from: usize,
        read: std::result::Result<(u8, usize), Frame3Error>,
    ) -> std::result::Result<(u8, Range<usize>, usize), NextError> {
        let (typ, n) = read.map_err(NextError::Frame)?;
        Ok((typ, from + FRAME3_HEADER..from + n, n))
    }

    /// The body check of the frame at `off`, which `next` has just returned.
    fn body_check(&self, off: i64) -> u32 {
        le32(&self.buf[(off - self.buf_at) as usize + 10..])
    }
}

/// What a scan calls for each record: the record, where its frame starts and how long the frame is.
pub type OnRecord<'a> = dyn FnMut(&Record3<'_>, i64, usize) -> std::result::Result<(), String> + 'a;
/// What a scan calls once, when the start checkpoint has been adopted.
pub type OnStart<'a> = dyn FnMut(&LogState) + 'a;

/// Opens segment `id` and replays it from its start: the header, the start checkpoint, then every frame. A tail
/// that is not a whole frame, or a retention checkpoint that is not complete, is cut off when `may_truncate` is
/// set, which is right for the active segment only; in a sealed one it is corruption. Anything else that does not
/// verify is corruption. Go's `scanSegmentCore`.
///
/// A version 4 segment that still has its full length ends differently. Its frames stop where its zeros begin, and
/// its newest mark says how far the data that was reported as written reaches. Up to the mark every frame must
/// verify, and the frame that ends there must carry the mark's body check: zeros or damage before the mark are
/// corruption, as a damaged frame inside the size is in version 3. Beyond the mark, whole frames are kept, as
/// version 3 keeps a whole frame that was never reported; whatever follows them that is not zero is the remains of
/// a write that was in flight, and with `may_truncate` it is overwritten with zeros. The mark is moved to the end
/// first, so that a second crash between the two steps finds the same thing again.
pub(crate) fn scan_segment_core(
    dir: &Path,
    id: u64,
    may_truncate: bool,
    mut on_record: Option<&mut OnRecord<'_>>,
    mut on_start: Option<&mut OnStart<'_>>,
) -> Result<(Segment, LogState)> {
    let path = join(dir, seg_name(id));
    let sealed = if may_truncate {
        let f = OpenOptions::new().read(true).write(true).open(&path)?;
        let len = f.metadata()?.len() as i64;
        Sealed::raw(f, len)
    } else {
        Sealed::open(&path, id)?
    };
    let file = &sealed.file;
    let size = sealed.len;
    if size < SEG_HEADER_SIZE as i64 {
        return corrupt(id, 0, format!("{size} bytes, shorter than the header"));
    }
    let mut header = [0; SEG_HEADER_SIZE];
    if sealed.read_logical(&mut header, 0)? != SEG_HEADER_SIZE {
        return corrupt(id, 0, "short segment header");
    }
    let version = match seg_header_version(&header) {
        Ok(version) => version,
        Err(why) => return corrupt(id, 0, why),
    };
    let marks = match version {
        SEG_VERSION_FULL => read_marks(file, size)?,
        _ => None,
    };
    let mut mark_holds = false;
    let mut st = LogState::new();
    let mut replayer = Replayer::new();
    replayer.want_segment = Some(id);
    let mut reader = FrameReader::new(&sealed, size, 0);
    let (mut at, mut cp_start, mut torn) = (SEG_HEADER_SIZE as i64, -1i64, false);
    let (mut last_pos, mut before_cp_pos) = (0i64, 0i64);
    let (mut last_crc, mut before_cp_crc) = (0u32, 0u32);
    let (mut data_start, mut started) = (0i64, false);
    while at < size {
        let (typ, body, n) = match reader.next(at) {
            Ok(frame) => frame,
            Err(NextError::Frame(Frame3Error::Short)) => {
                torn = true;
                break;
            }
            // Where a full-length segment's frames stop there are zeros, the remains of a write, or a mark.
            Err(NextError::Frame(_)) if marks.is_some() => {
                torn = true;
                break;
            }
            Err(e) => return corrupt(id, at, e),
        };
        if at == SEG_HEADER_SIZE as i64 && typ != F3_CP_BEGIN {
            return corrupt(
                id,
                at,
                format!("the first frame is type {typ}, not the start checkpoint"),
            );
        }
        if typ == F3_CP_BEGIN && !replayer.in_checkpoint() {
            (cp_start, before_cp_pos, before_cp_crc) = (at, last_pos, last_crc);
        }
        match replayer.frame(&mut st, typ, &reader.buf[body]) {
            Ok(Applied::Record(rec)) => {
                if let Some(on_record) = on_record.as_mut() {
                    on_record(&rec, at, n).map_err(SegError::Callback)?;
                }
            }
            Ok(_) => {}
            Err(e) => return corrupt(id, at, e),
        }
        (last_pos, last_crc) = (at, reader.body_check(at));
        at += n as i64;
        if marks.is_some_and(|(mark, _)| mark.end == at) {
            mark_holds = marks.is_some_and(|(mark, _)| mark.last_crc == last_crc);
        }
        if !started && replayer.checkpoints == 1 {
            started = true;
            data_start = at;
            if let Some(on_start) = on_start.as_mut() {
                on_start(&st);
            }
        }
    }
    let frames_end = at;
    if replayer.in_checkpoint() {
        if replayer.checkpoints == 0 {
            return corrupt(id, cp_start, "the start checkpoint is incomplete");
        }
        // A retention checkpoint that is not complete has had no effect: the segment ends before it.
        (at, torn, last_pos, last_crc) = (cp_start, true, before_cp_pos, before_cp_crc);
    }
    if replayer.checkpoints == 0 {
        return corrupt(id, SEG_HEADER_SIZE as i64, "no start checkpoint");
    }
    drop(reader);
    // A version 4 segment whose frames fill the file to its last byte was cut to its data: it is sealed.
    let full = match marks.filter(|_| torn || at < size) {
        None => None,
        Some((mark, limit)) => {
            if frames_end > limit {
                return corrupt(id, limit, "frames reach into the marks of a full-length segment");
            }
            // Against `at`, which a retention checkpoint that is not complete has moved back. No mark is ever set
            // inside one: this engine writes a checkpoint only at a segment's start, whole with its header, and a
            // migration sets the mark after the scan has cut such a checkpoint off. A mark past `at` is data lost.
            if mark.end > at || !mark_holds {
                return corrupt(
                    id,
                    at.min(mark.end),
                    format!(
                        "data that was reported as written, up to {}, is missing or damaged",
                        mark.end
                    ),
                );
            }
            let remains = end_of_remains(file, at, limit)? - at;
            let mut full = Full {
                limit,
                seq: mark.seq,
                marked: mark.end,
                when: MarkWhen::default(),
            };
            if remains > 0 || mark.end != at {
                if !may_truncate {
                    if remains > 0 {
                        return corrupt(
                            id,
                            at,
                            "a full-length segment has the remains of a write after its frames",
                        );
                    }
                } else {
                    let moved = Mark {
                        seq: mark.seq + 1,
                        end: at,
                        last_crc,
                    };
                    file.write_all_at(&moved.encode(), Mark::slot(moved.seq, limit))
                        .map_err(|e| named("write", &path, e))?;
                    sync_file(file, &path)?;
                    (full.seq, full.marked) = (moved.seq, moved.end);
                    write_zeros(file, at, at + remains).map_err(|e| named("write", &path, e))?;
                }
            }
            Some((full, remains))
        }
    };
    if full.is_none() && (torn || at < size) {
        if !may_truncate {
            return corrupt(id, at, "a sealed segment has a torn or partial tail");
        }
        if version == SEG_VERSION_FULL {
            // Cutting it would be version 3's answer to a file that grows. This one never did.
            return corrupt(id, at, "a full-length segment has no whole mark");
        }
        file.set_len(at as u64).map_err(|e| named("truncate", &path, e))?;
    }
    if may_truncate {
        sync_file(file, &path)?;
    }
    let cut_off = match full {
        Some((_, remains)) => remains,
        None => size - at,
    };
    Ok((
        Segment {
            version,
            full: full.map(|(full, _)| full),
            data_start,
            torn: Truncation { at, bytes: cut_off },
            file: sealed.file,
            path,
            id,
            end: at,
            last_pos,
            last_crc,
        },
        st,
    ))
}

/// Go's `scanSegment`: the active segment, whose torn tail is cut.
#[allow(dead_code)] // its callers are backup and verification, which come with row 8
pub(crate) fn scan_segment(dir: &Path, id: u64, on_record: Option<&mut OnRecord<'_>>) -> Result<(Segment, LogState)> {
    scan_segment_core(dir, id, true, on_record, None)
}

/// Readers of sealed segments, and the segments retired while one was reading. Go's `segPins`.
#[derive(Debug, Default)]
pub struct SegPins {
    readers: HashMap<u64, usize>,
    dead: BTreeSet<u64>,
}

impl SegPins {
    /// Registers a reader. False when the segment was retired: it must not be opened.
    pub fn acquire(&mut self, id: u64) -> bool {
        if self.dead.contains(&id) {
            return false;
        }
        *self.readers.entry(id).or_insert(0) += 1;
        true
    }

    /// A reader is done. True when it was the last one of a retired segment: the files can go now.
    pub fn release(&mut self, id: u64) -> bool {
        let left = self.readers.get(&id).copied().unwrap_or(0).saturating_sub(1);
        if left > 0 {
            self.readers.insert(id, left);
            return false;
        }
        self.readers.remove(&id);
        self.dead.remove(&id)
    }

    /// The segment is retired. True when no reader holds it, so its files can go at once.
    pub fn retire(&mut self, id: u64) -> bool {
        if self.readers.get(&id).copied().unwrap_or(0) > 0 {
            self.dead.insert(id);
            return false;
        }
        true
    }
}

/// The filters of sealed segments that are in memory. Go's `idFilterCache`.
#[derive(Debug, Default)]
pub struct IdFilterCache {
    /// Every sealed segment's filter in log order, when all of them are resident.
    // Share the filter bytes. Rebuilding this order on every seal used to
    // duplicate up to FILTER_CACHE_BYTES and copy all prior payloads.
    ordered: Option<Vec<Arc<IdFilter>>>,
    entries: HashMap<u64, Arc<IdFilter>>,
    order: Vec<u64>,
    bytes: usize,
}

impl IdFilterCache {
    pub fn remove(&mut self, id: u64) {
        if let Some(f) = self.entries.remove(&id) {
            self.ordered = None;
            self.bytes -= f.0.len();
            self.order.retain(|k| *k != id);
        }
    }

    pub fn put(&mut self, id: u64, f: IdFilter) {
        if self.entries.contains_key(&id) {
            return;
        }
        self.ordered = None;
        while self.bytes + f.0.len() > FILTER_CACHE_BYTES && !self.order.is_empty() {
            let k = self.order.remove(0);
            if let Some(old) = self.entries.remove(&k) {
                self.bytes -= old.0.len();
            }
        }
        self.bytes += f.0.len();
        self.entries.insert(id, Arc::new(f));
        self.order.push(id);
    }

    pub fn get(&self, id: u64) -> Option<&IdFilter> {
        self.entries.get(&id).map(Arc::as_ref)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The filters of `ids` in that order, when every one of them and nothing else is resident.
    fn ordered_filters(&mut self, ids: &[u64]) -> bool {
        if self.ordered.is_some() {
            return true;
        }
        if self.entries.len() != ids.len() {
            return false;
        }
        let Some(filters) = ids
            .iter()
            .map(|id| self.entries.get(id).cloned())
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        self.ordered = Some(filters);
        true
    }
}

#[test]
fn ordered_filter_views_share_bytes_and_invalidate_on_change() {
    let mut cache = IdFilterCache::default();
    for id in [1, 2] {
        cache.put(id, IdFilter(vec![id as u8; 4096]));
    }
    assert!(cache.ordered_filters(&[1, 2]));
    let ordered = cache.ordered.as_ref().unwrap();
    for (i, id) in [1, 2].into_iter().enumerate() {
        assert!(std::ptr::eq(ordered[i].as_ref(), cache.get(id).unwrap()));
    }
    cache.remove(1);
    assert!(cache.ordered.is_none());
    assert!(!cache.ordered_filters(&[1, 2]));
    cache.put(3, IdFilter(vec![3; 4096]));
    assert!(cache.ordered_filters(&[2, 3]));
    assert_eq!(cache.bytes, 8192);
    assert_eq!(cache.ordered.as_ref().unwrap()[0].0[0], 2);
}

/// A record read from a segment, with its own copies of the bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnedRecord {
    pub partition: u32,
    pub offset: u64,
    pub time: i64,
    pub key: Vec<u8>,
    pub id: Vec<u8>,
    pub value: Vec<u8>,
}

/// A directory of segments. Go's `segLog`.
#[derive(Debug)]
pub struct SegLog {
    directory: directory::Directory,
    route_filters: bool,
    pub(crate) packed: bool,
    #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
    pub(crate) lz4: bool,
    #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
    packing: Option<std::thread::JoinHandle<io::Result<()>>>,
    /// The node's scratch for encoding the frames of a publication. Go's `publishBuf`.
    pub(crate) publish_buf: Vec<u8>,
    /// The size of every segment file together, which the node keeps for its cap. Go's `bytes`.
    pub(crate) bytes: i64,
    /// Set by the node when it uses ID filters.
    pub(crate) filters: Option<IdFilterCache>,
    /// Exact lookups of an ID in a sealed segment's index.
    pub(crate) id_probes: u64,
    /// Indexes loaded because they were not in the cache.
    pub(crate) index_loads: u64,
    /// Filters read at the same time as others, before a lookup goes through the sealed segments
    /// (`read_filters_at_once`).
    pub(crate) filters_read_at_once: u64,
    pub(crate) dir: PathBuf,
    /// Sealed segment IDs, ascending. The active segment is not among them.
    pub(crate) ids: Vec<u64>,
    pub(crate) active: Option<Segment>,
    /// As of opening: the state the active segment replays to.
    pub(crate) state: LogState,
    /// The active segment's index: built by the scan, extended by `observe`.
    pub(crate) idx: Option<SegIndex>,
    /// Set by a failed write or roll: the log refuses further writes until it is opened again.
    failed: Option<Arc<SegError>>,
    locations: LocationCache,
    cache: HashMap<u64, Arc<SegIndex>>,
    /// For each sealed segment whose index this process has had in hand, the first offset of every partition
    /// in it ([`first_offsets`]). The search for the segment that holds an offset reads these and no index. They
    /// are kept apart from the cache and are not pushed out of it: a partition is sixteen bytes a segment.
    firsts: HashMap<u64, Box<[(u32, u64)]>>,
    frequency: Option<IndexFrequency>,
    cache_id_bytes: usize,
    cache_order: Vec<u64>,
    pins: SegPins,
    /// Indexes rebuilt by scanning a segment because the index file was missing or wrong.
    pub(crate) rebuilds: usize,
    /// The last failure to write an index file. It is a hint, so never fatal.
    pub(crate) idx_err: Option<String>,
    /// Set for a version 4 log, whose active segment has its full length: when its mark is moved.
    pub(crate) full_length: Option<MarkWhen>,
    /// The room the next segment needs at least, for a write that the active one cannot take. The roll takes it.
    pub(crate) next_room: i64,
    /// The file made ahead for the next segment of a version 4 log, and the thread's word about it.
    ahead: Arc<std::sync::Mutex<Ahead>>,
    /// The thread that makes it, last started. It is waited for when the log is closed or dropped, so that it
    /// never writes in the directory after the store has been given up.
    ahead_thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SegLog {
    fn drop(&mut self) {
        let _ = self.finish_packing();
        self.end_ahead();
    }
}

fn id_table_bytes(x: &SegIndex) -> usize {
    x.ids.slots() * 16
}

/// What the search for a segment asks of an index, [`SegIndex::first`] of each partition it can answer for: the
/// partition's first record in the segment, or with none there its next offset when the segment began. Sorted by
/// partition. A partition that is not in it has the answer `first` gives for one it does not know, zero.
fn first_offsets(x: &SegIndex) -> Box<[(u32, u64)]> {
    let mut pids: Vec<u32> = x.start_next.keys().copied().chain(x.partitions()).collect();
    pids.sort_unstable();
    pids.dedup();
    pids.into_iter().map(|pid| (pid, x.first(pid))).collect()
}

fn start_index(st: &LogState) -> SegIndex {
    SegIndex::new(st.start_next())
}

/// Opens the log in `dir`, creating the directory. Leftover temporary segments are removed, the IDs must be
/// contiguous, and the highest segment is replayed and its torn tail cut. With no segment the log is empty and
/// waits for `start`. Go's `openSegLog`.
pub(crate) fn open_seg_log(dir: &Path) -> Result<SegLog> {
    // The environment chooses the format of a NEW log only: a log that has a `FORMAT` file or a segment keeps
    // what it is. The mark of a version 4 log is moved before the reply, always: a record is never reported
    // before its mark is on disk. [`MarkWhen::Trailing`] is not offered to a store; it is built and tested, and
    // what it leaves unseen after a crash changes what a reply means.
    let new_full = std::env::var_os("DOSTOEVSKY_SEGMENT_FORMAT").is_some_and(|v| v == "4");
    open_seg_log_as(dir, new_full, MarkWhen::Before)
}

/// [`open_seg_log`] with the choices spelled out: `new_full` makes a log that is empty a version 4 log, and
/// `when` is when a version 4 log's marks are moved.
pub(crate) fn open_seg_log_as(dir: &Path, new_full: bool, when: MarkWhen) -> Result<SegLog> {
    crate::goos::mkdir_all(dir)?;
    let mut ids = Vec::new();
    let mut idents = Vec::new();
    for entry in crate::goos::read_dir(dir).map_err(io::Error::from)? {
        // A name is bytes, as in Go, where a string holds any bytes: a staging name that is not UTF-8 is a
        // leftover like any other and is removed.
        let name = entry.name;
        let bytes = name.as_bytes();
        if (bytes.starts_with(b"seg-") && bytes.ends_with(b".tmp")) || bytes == b"FORMAT.tmp" {
            crate::journal::remove(&join(dir, &name))?;
            continue;
        }
        ids.extend(name.to_str().and_then(parse_seg_name));
        idents.extend(name.to_str().and_then(parse_ident_name));
    }
    // An identity hint whose segment is gone (Go's retention removes a segment's files without it) is removed. It
    // could match nothing anyway: segment IDs are not used again.
    ids.sort_unstable();
    for id in idents.into_iter().filter(|id| ids.binary_search(id).is_err()) {
        let _ = crate::journal::remove(&join(dir, ident_name(id)));
    }
    // The store's own word on its format goes before the caller's, which counts only for a log with no file
    // and no segment yet.
    let format = read_format(dir)?;
    if format == Some(StoreFormat::Migrating) {
        let why = "FORMAT says a migration to version 4 was begun and not finished: run the migration again";
        return Err(corrupt_log(why));
    }
    let new_full = (new_full && !matches!(format, Some(StoreFormat::Packed | StoreFormat::Lz4)))
        || format == Some(StoreFormat::Full);
    for pair in ids.windows(2) {
        if pair[1] != pair[0] + 1 {
            return corrupt(
                pair[0] + 1,
                -1,
                format!(
                    "the segment is missing (segments {} and {} are present)",
                    pair[0], pair[1]
                ),
            );
        }
    }
    let mut log = SegLog {
        publish_buf: Vec::new(),
        bytes: 0,
        filters: None,
        directory: Default::default(),
        route_filters: false,
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        lz4: format == Some(StoreFormat::Lz4),
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        packing: None,
        packed: matches!(format, Some(StoreFormat::Packed | StoreFormat::Lz4)),
        id_probes: 0,
        index_loads: 0,
        filters_read_at_once: 0,
        dir: dir.to_path_buf(),
        ids: Vec::new(),
        active: None,
        state: LogState::new(),
        idx: None,
        failed: None,
        locations: LocationCache::default(),
        cache: HashMap::new(),
        firsts: HashMap::new(),
        frequency: None,
        cache_id_bytes: 0,
        cache_order: Vec::new(),
        pins: SegPins::default(),
        rebuilds: 0,
        idx_err: None,
        full_length: new_full.then_some(when),
        next_room: 0,
        ahead: Arc::default(),
        ahead_thread: None,
    };
    let Some(top) = ids.pop() else {
        return Ok(log);
    };
    // Checked before the scan, which repairs a tail in the way of the version the header names.
    let named_full = {
        let mut header = [0u8; SEG_HEADER_SIZE];
        let file = File::open(join(dir, seg_name(top)))?;
        let whole = read_full_at(&file, &mut header, 0)? == SEG_HEADER_SIZE;
        whole && seg_header_version(&header) == Ok(SEG_VERSION_FULL)
    };
    if named_full != (format == Some(StoreFormat::Full)) {
        let why = match named_full {
            true => "the newest segment is version 4 and the store has no FORMAT that says so",
            false => "FORMAT says version 4 and the newest segment is not",
        };
        return corrupt(top, 0, why);
    }
    let (mut segment, state, idx) = scan_with_index(dir, top, true)?;
    log.full_length = None;
    if segment.version == SEG_VERSION_FULL {
        let Some(full) = segment.full.as_mut() else {
            // A roll makes the next segment before it cuts the old one, so the newest is never a cut one.
            return corrupt(top, -1, "the newest segment was cut to its data and nothing follows it");
        };
        full.when = when;
        log.full_length = Some(when);
        if let Some(before) = ids.last() {
            finish_cut(dir, *before)?;
        }
    }
    (log.active, log.state, log.idx, log.ids) = (Some(segment), state, Some(idx), ids);
    Ok(log)
}

/// Cuts segment `id` to its data if a roll stopped between making its successor and cutting it. A segment that
/// has no mark where a full-length one keeps its two was cut already, and is not read.
fn finish_cut(dir: &Path, id: u64) -> Result<()> {
    let file = File::open(join(dir, seg_name(id)))?;
    let mut header = [0u8; SEG_HEADER_SIZE];
    if read_full_at(&file, &mut header, 0)? != SEG_HEADER_SIZE
        || seg_header_version(&header) != Ok(SEG_VERSION_FULL)
        || read_marks(&file, file.metadata()?.len() as i64)?.is_none()
    {
        return Ok(());
    }
    drop(file);
    let (mut segment, _) = scan_segment_core(dir, id, true, None, None)?;
    Ok(segment.cut()?)
}

/// Replays a segment and builds its index on the way.
fn scan_with_index(dir: &Path, id: u64, may_truncate: bool) -> Result<(Segment, LogState, SegIndex)> {
    let idx = std::cell::RefCell::new(SegIndex::new(BTreeMap::new()));
    let (segment, state) = scan_segment_core(
        dir,
        id,
        may_truncate,
        Some(&mut |rec, at, _| {
            idx.borrow_mut().observe(rec, at);
            Ok(())
        }),
        Some(&mut |st| idx.borrow_mut().start_next = st.start_next()),
    )?;
    Ok((segment, state, idx.into_inner()))
}

fn footer_of(segment: &Segment) -> IdxFooterInfo {
    IdxFooterInfo {
        segment: segment.id,
        size: segment.end as u64,
        last_pos: segment.last_pos as u64,
        last_crc: segment.last_crc,
    }
}

impl SegLog {
    /// Whether the store is version 4: its active segment has, or its first one will have, its full length.
    pub(crate) fn is_full_length(&self) -> bool {
        self.full_length.is_some()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Sealed segment IDs, ascending. The active segment is not among them.
    pub fn ids(&self) -> &[u64] {
        &self.ids
    }

    pub fn active(&self) -> Option<&Segment> {
        self.active.as_ref()
    }

    /// As of opening: the state the active segment replays to.
    pub fn state(&self) -> &LogState {
        &self.state
    }

    /// Exact lookups of an ID in a sealed segment's index, indexes loaded because they were not in the cache, and
    /// indexes rebuilt from their segment because the index file was missing or wrong.
    pub fn counters(&self) -> (u64, u64, usize) {
        (self.id_probes, self.index_loads, self.rebuilds)
    }

    /// The last failure to write an index file, if any. The file is a hint, so this is never fatal.
    pub fn idx_err(&self) -> Option<&str> {
        self.idx_err.as_deref()
    }

    /// Turns on the ID filters: from here on a sealed segment gets a filter in memory and a filter file.
    pub(crate) fn enable_id_filters(&mut self) {
        self.filters.get_or_insert_with(IdFilterCache::default);
    }

    pub(crate) fn check_failed(&self) -> Result<()> {
        match &self.failed {
            Some(e) => Err(SegError::Failed(e.clone())),
            None => Ok(()),
        }
    }

    pub(crate) fn fail(&mut self, e: SegError) -> SegError {
        let e = Arc::new(e);
        self.failed = Some(e.clone());
        SegError::Failed(e)
    }

    /// The error that stopped the log, if one did.
    pub fn failed(&self) -> Option<&SegError> {
        self.failed.as_deref()
    }

    /// Creates the first segment of an empty log, with `cp` as its start checkpoint.
    pub(crate) fn start(&mut self, cp: &Checkpoint3) -> Result<()> {
        if self.active.is_some() || !self.ids.is_empty() {
            return Err(SegError::AlreadyStarted);
        }
        let mut st = LogState::new();
        st.load(cp)?;
        let room = self.room();
        if room.is_some() {
            // Before the first segment, so that no version 4 segment is ever in a store that does not say 4.
            write_format(&self.dir, StoreFormat::Full).map_err(|e| self.fail(e))?;
        }
        let segment = create_segment(&self.dir, 1, cp, room).map_err(|e| self.fail(e))?;
        self.idx = Some(start_index(&st));
        (self.active, self.state) = (Some(segment), st);
        Ok(())
    }

    /// What a new segment of this log is made with: nothing for version 3, and for version 4 its room for frames
    /// and when its mark is moved.
    fn room(&mut self) -> Option<(i64, MarkWhen)> {
        let need = std::mem::take(&mut self.next_room);
        self.full_length
            .map(|when| (FULL_TAIL.load(Ordering::Relaxed).max(need), when))
    }

    /// Moves the active segment's mark to its end, if it trails. For a log that has been idle.
    pub(crate) fn mark_now(&mut self) -> Result<()> {
        self.check_failed()?;
        let moved = self.active.as_mut().map(Segment::mark_now);
        match moved {
            Some(Err(e)) => Err(self.fail(e)),
            _ => Ok(()),
        }
    }

    /// Tells the active segment's index about a record that was appended at `pos`.
    pub(crate) fn observe(&mut self, rec: &Record3<'_>, pos: i64) {
        if let Some(idx) = self.idx.as_mut() {
            idx.observe(rec, pos);
        }
    }

    /// Appends whole frames to the active segment and syncs them. A failure stops the log.
    pub(crate) fn append(&mut self, frames: &[u8]) -> Result<()> {
        self.check_failed()?;
        let Some(active) = self.active.as_mut() else {
            return Err(SegError::NotStarted);
        };
        active.append(frames).map_err(|e| self.fail(e))?;
        self.make_ahead();
        Ok(())
    }

    /// Has the next segment's file made ahead, once, when the active segment of a version 4 log holds enough
    /// for a roll to be near. A thread of its own writes the zeros, so that the roll does not. If the thread
    /// cannot be started, is not done when the roll comes, or the one started for an earlier segment is still
    /// running, the roll makes the segment itself.
    fn make_ahead(&mut self) {
        let Some(active) = self.active.as_ref().filter(|_| self.full_length.is_some()) else {
            return;
        };
        if active.end - active.data_start < SPARE_AFTER.load(Ordering::Relaxed) {
            return;
        }
        let next = active.id + 1;
        let mut ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        if ahead.wanted == next || self.ahead_thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        ahead.wanted = next;
        let room = active.data_start + FULL_TAIL.load(Ordering::Relaxed) + SPARE_SLACK;
        let size = (room + MARK_BLOCK - 1) / MARK_BLOCK * MARK_BLOCK + MARK_AREA;
        let (dir, shared) = (self.dir.clone(), self.ahead.clone());
        let started = std::thread::Builder::new()
            .name("dostoevsky-segment-ahead".into())
            .spawn(move || make_spare(&dir, next, size, &shared));
        match started {
            Ok(thread) => self.ahead_thread = Some(thread),
            Err(_) => ahead.wanted = 0,
        }
    }

    /// Ends the making of files ahead: nothing is wanted any more, a thread still writing is waited for (it
    /// removes the file it made), and a file that is ready is removed. Done when the log is closed or dropped,
    /// before the store is given up.
    fn end_ahead(&mut self) {
        self.ahead.lock().unwrap_or_else(|e| e.into_inner()).wanted = 0;
        if let Some(thread) = self.ahead_thread.take() {
            let _ = thread.join();
        }
        let ready = self.ahead.lock().unwrap_or_else(|e| e.into_inner()).ready.take();
        if let Some(Spare { file, path, .. }) = ready {
            drop(file);
            let _ = crate::journal::remove(&path);
        }
    }

    /// The file made ahead for segment `id`, if it is ready. Whatever was being made is given up either way: a
    /// thread that is still writing removes its file when it is done.
    fn take_spare(&mut self, id: u64) -> Option<Spare> {
        let mut ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        ahead.wanted = 0;
        let spare = ahead.ready.take()?;
        if spare.id == id {
            return Some(spare);
        }
        let _ = crate::journal::remove(&spare.path);
        None
    }

    /// Whether the file made ahead for the next segment is ready. For tests, which wait for it.
    #[cfg(test)]
    pub(crate) fn spare_ready(&self) -> bool {
        self.ahead.lock().unwrap().ready.is_some()
    }

    /// Makes the segment that follows the active one: out of the file made ahead when there is one with room
    /// enough, and from nothing otherwise.
    fn next_segment(&mut self, id: u64, cp: &Checkpoint3) -> Result<Segment> {
        let room = self.room();
        if let (Some((room, when)), Some(spare)) = (room, self.take_spare(id)) {
            if let Some(segment) = adopt_spare(&self.dir, spare, cp, room, when)? {
                return Ok(segment);
            }
        }
        create_segment(&self.dir, id, cp, room)
    }

    /// Seals the active segment and starts the next one with `cp` as its start checkpoint. The sealed segment's
    /// index goes into the cache and into its index file; a failure to write that file is recorded and is not an
    /// error, because the file is a hint.
    pub(crate) fn roll(&mut self, cp: &Checkpoint3) -> Result<()> {
        self.finish_packing()?;
        self.check_failed()?;
        let Some(old_id) = self.active.as_ref().map(|s| s.id) else {
            return Err(SegError::NotStarted);
        };
        let mut st = LogState::new();
        st.load(cp)?;
        let segment = self.next_segment(old_id + 1, cp).map_err(|e| self.fail(e))?;
        let mut old = self.active.replace(segment).expect("checked above");
        if old.is_full_length() {
            // The successor is in place and durable: now the old segment is cut to its data. A process that
            // stops here leaves the cut to the next opening.
            let cut = seam::at("segment.sync")
                .map_err(SegError::Injected)
                .and_then(|()| old.cut().map_err(SegError::Io));
            if let Err(e) = cut {
                return Err(self.fail(e));
            }
        }
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        if self.packed {
            let dir = self.dir.clone();
            let prefer_lz4 = self.lz4;
            let file = old.file.try_clone().map_err(|e| self.fail(e.into()))?;
            let len = old.end as u64;
            self.packing = Some(
                std::thread::Builder::new()
                    .name("dost-pack".into())
                    .spawn(move || packed::pack(&dir, old_id, &file, len, prefer_lz4))
                    .map_err(|e| self.fail(e.into()))?,
            );
        }
        let mut old_idx = self
            .idx
            .replace(start_index(&st))
            .expect("an active segment has an index");
        let info = footer_of(&old);
        old_idx.footer = info;
        let old_idx = Arc::new(old_idx);
        self.ids.push(old.id);
        let firsts = first_offsets(&old_idx);
        self.firsts.insert(old.id, firsts.clone());
        self.cache_put(old.id, old_idx.clone());
        if self.filters.is_some() {
            if old_idx.ids.is_empty() {
                self.filters
                    .as_mut()
                    .expect("checked above")
                    .put(old.id, IdFilter::default());
            } else {
                // A memory owner routes full-window lookups through its runs.
                // Keep sparse positions and the exact collision table in .idx.
                if !self.route_filters {
                    let _ = self.remember_filter(old.id, &old_idx);
                }
                if self.ids.len() >= 16 {
                    self.filters = Some(Default::default());
                } // a hint: its failure changes nothing
            }
        }
        // The first offsets are in the segment's hint whatever the filters did, so that a start need not load the
        // index of every segment a search passes through to learn them.
        keep_firsts_in_ident(&self.dir, old.id, &firsts);
        drop(old);
        if let Err(e) = self.write_hint(&idx_name(old_id), &encode_seg_index(&old_idx, info)) {
            self.idx_err = Some(e.to_string());
        }
        Ok(())
    }

    /// Closes the log. Go's `close`; the descriptor closes when the value is dropped. A mark that trails its
    /// writes is moved to the end first; if that fails, the next opening does it. The making of a file ahead is
    /// ended when the value is dropped (`end_ahead`).
    pub(crate) fn close(mut self) {
        let _ = self.mark_now();
    }

    /// Writes a hint file beside the segments: under a temporary name, synced, renamed, the directory synced.
    fn write_hint(&self, name: &str, data: &[u8]) -> io::Result<()> {
        let (tmp, final_path) = (join(&self.dir, format!("{name}.tmp")), join(&self.dir, name));
        let _ = crate::journal::remove(&tmp); // a leftover from an attempt that crashed
        let file = create_new(&tmp)?;
        let written = file
            .write_all_at(data, 0)
            .map_err(|e| named("write", &tmp, e))
            .and_then(|()| sync_file(&file, &tmp))
            .and_then(|()| std::fs::rename(&tmp, &final_path).map_err(|e| renamed(&tmp, &final_path, e)));
        drop(file);
        if let Err(e) = written {
            let _ = crate::journal::remove(&tmp);
            return Err(e);
        }
        sync_directory(&self.dir)
    }

    fn evict_index(&mut self, i: usize) {
        let id = self.cache_order.remove(i);
        if let Some(x) = self.cache.remove(&id) {
            self.cache_id_bytes -= id_table_bytes(&x);
        }
    }

    /// Go's `cachePut`: the newest 32 indexes, and no more than 8 MiB of ID tables unless one index alone is more.
    /// With admission on, [`SegLog::admit_index`] decides instead.
    fn cache_put(&mut self, id: u64, x: Arc<SegIndex>) {
        if self.frequency.is_some() {
            self.admit_index(id, x);
            return;
        }
        match self.cache.get(&id) {
            Some(prev) => self.cache_id_bytes -= id_table_bytes(prev),
            None => self.cache_order.push(id),
        }
        self.cache_id_bytes += id_table_bytes(&x);
        self.cache.insert(id, x);
        while self.cache_order.len() > IDX_CACHE_SIZE
            || (self.cache_order.len() > 1 && self.cache_id_bytes > IDX_CACHE_ID_BYTES)
        {
            self.evict_index(0);
        }
    }

    /// Turns on admission by frequency for the index cache. Go's `EnableIndexAdmission`, for the log.
    pub(crate) fn enable_index_admission(&mut self) {
        if self.frequency.is_none() {
            self.frequency = Some(IndexFrequency::default());
            while !self.cache_order.is_empty() && self.cache_id_bytes > IDX_CACHE_ID_BYTES - FREQUENCY_CHARGE {
                self.evict_index(0);
            }
        }
    }

    /// Go's `admitIndex`: an index enters the cache only if the residents it would push out are asked for less
    /// often than it is.
    fn admit_index(&mut self, id: u64, x: Arc<SegIndex>) {
        const BUDGET: usize = IDX_CACHE_ID_BYTES - FREQUENCY_CHARGE;
        let size = id_table_bytes(&x);
        if size > BUDGET || self.cache.contains_key(&id) {
            return; // too large, or already there: a sealed index never changes
        }
        let frequency = self.frequency.as_ref().expect("admission is on");
        let score = frequency.score(id);
        let mut shortage = (self.cache_id_bytes + size) as i64 - BUDGET as i64;
        if shortage > 0 {
            for resident in &self.cache_order {
                if frequency.score(*resident) < score {
                    shortage -= id_table_bytes(&self.cache[resident]) as i64;
                    if shortage <= 0 {
                        break;
                    }
                }
            }
            if shortage > 0 {
                return;
            }
        }
        while self.cache_order.len() >= IDX_CACHE_SIZE || self.cache_id_bytes + size > BUDGET {
            let frequency = self.frequency.as_ref().expect("admission is on");
            let (mut victim, mut least) = (0, frequency.score(self.cache_order[0]));
            for (i, k) in self.cache_order.iter().enumerate() {
                let v = frequency.score(*k);
                if v < least {
                    (least, victim) = (v, i);
                }
            }
            if score <= least {
                return;
            }
            self.evict_index(victim);
        }
        self.cache_order.push(id);
        self.cache_id_bytes += size;
        self.cache.insert(id, x);
    }

    /// Whether a sealed segment's index is in the cache.
    pub fn index_cached(&self, id: u64) -> bool {
        self.cache.contains_key(&id)
    }

    /// Reads a sealed segment's index file and checks it against the segment. Any failure means "rebuild".
    fn load_idx_file(&self, id: u64) -> Result<SegIndex> {
        let b = self.index_bytes(id)?;
        let (mut x, info) = decode_seg_index(&b).map_err(|(_, e)| SegError::IdxInvalid(e.0))?;
        self.check_index_segment(id, info)?;
        x.footer = info;
        Ok(x)
    }

    fn index_bytes(&self, id: u64) -> Result<Vec<u8>> {
        let file = File::open(join(&self.dir, idx_name(id)))?;
        let size = file.metadata()?.len();
        if size > 32 << 20 {
            return Err(SegError::IdxInvalid(format!("{size} bytes")));
        }
        let mut b = vec![0u8; size as usize];
        let n = read_full_at(&file, &mut b, 0)?;
        b.truncate(n);
        Ok(b)
    }

    pub(crate) fn cached_sparse(&self, id: u64, pid: u32) -> Option<&IdxPart> {
        if self.active.as_ref().is_some_and(|a| a.id == id) {
            return self.idx.as_ref()?.sparse(pid);
        }
        self.locations
            .parts
            .get(&(id, pid))
            .map(|v| &v.1)
            .or_else(|| self.cache.get(&id)?.sparse(pid))
    }

    fn sparse_part(&self, id: u64, pid: u32) -> Result<IdxPart> {
        let b = self.index_bytes(id)?;
        let (part, info) = decode_sparse_part(&b, pid).map_err(|(_, e)| SegError::IdxInvalid(e.0))?;
        self.check_index_segment(id, info)?;
        part.ok_or(SegError::NotFound)
    }

    /// Whether a hint's footer describes the segment as it is: its ID, its size, and its last frame.
    fn check_index_segment(&self, id: u64, info: IdxFooterInfo) -> Result<()> {
        check_index_segment_in(&self.dir, id, info)
    }

    /// Builds a sealed segment's index by replaying the segment, and writes the index file again.
    fn rebuild_idx(&mut self, id: u64) -> Result<SegIndex> {
        let (segment, _, mut idx) = scan_with_index(&self.dir, id, false)?;
        if segment.is_full_length() {
            return corrupt(id, segment.end, "a sealed segment still has its full length");
        }
        self.rebuilds += 1;
        let info = footer_of(&segment);
        drop(segment);
        idx.footer = info;
        if let Err(e) = self.write_hint(&idx_name(id), &encode_seg_index(&idx, info)) {
            self.idx_err = Some(e.to_string());
        }
        Ok(idx)
    }

    /// A sealed segment's index: from the cache, else from its file, else rebuilt from the segment.
    pub(crate) fn sealed_index(&mut self, id: u64) -> Result<Arc<SegIndex>> {
        if let Some(frequency) = self.frequency.as_mut() {
            frequency.observe(id);
        }
        if let Some(x) = self.cache.get(&id) {
            return Ok(x.clone());
        }
        self.load_sealed(id)
    }

    /// Loads a sealed segment's index, which the cache has not got: from its file, else rebuilt from the segment.
    /// The one place where an index is loaded. It is offered to the cache, and the segment's first offsets are
    /// kept: a sealed index never changes, so what is kept of it once is right for as long as the segment is
    /// there.
    fn load_sealed(&mut self, id: u64) -> Result<Arc<SegIndex>> {
        self.index_loads += 1;
        let x = match self.load_idx_file(id) {
            Ok(x) => x,
            Err(_) => self.rebuild_idx(id)?,
        };
        let x = Arc::new(x);
        let learnt = !self.firsts.contains_key(&id);
        self.firsts.entry(id).or_insert_with(|| first_offsets(&x));
        if learnt {
            // Met for the first time in this process: a segment sealed before the offsets went into the hint, or a
            // hint that could not be trusted. Written here, it is read at the next start.
            keep_firsts_in_ident(&self.dir, id, &self.firsts[&id]);
        }
        self.cache_put(id, x.clone());
        Ok(x)
    }

    /// Whether the first offsets of a sealed segment are kept.
    #[cfg(test)]
    pub(crate) fn first_offsets_kept(&self, id: u64) -> bool {
        self.firsts.contains_key(&id)
    }

    /// [`SegIndex::first`] of a sealed segment's index, without the index when the segment's first offsets are
    /// kept. They are kept from the moment the segment was sealed, or from the segment's hint, or from the first time
    /// its index was loaded: a segment whose hint has no offsets costs one load here, once, and gets them in its hint.
    fn sealed_first(&mut self, id: u64, pid: u32) -> Result<u64> {
        if !self.firsts.contains_key(&id) {
            if let Some(kept) = read_ident(&self.dir, id).and_then(|ident| ident.firsts) {
                self.firsts.insert(id, kept.into_boxed_slice());
                return self.sealed_first(id, pid);
            }
            // The frequency of the index's use is not counted for this: nothing was looked up in it.
            let x = match self.cache.get(&id) {
                Some(x) => x.clone(),
                None => self.load_sealed(id)?,
            };
            self.firsts.entry(id).or_insert_with(|| first_offsets(&x));
        }
        let firsts = &self.firsts[&id];
        Ok(firsts
            .binary_search_by_key(&pid, |(p, _)| *p)
            .map_or(0, |at| firsts[at].1))
    }

    /// The segment that holds the record and where to start reading for it: the position of the nearest indexed
    /// record at or before it. Go's `locate`.
    pub(crate) fn locate(&mut self, pid: u32, off: u64) -> Result<(u64, i64)> {
        if let Some(idx) = self.idx.as_ref().filter(|idx| off >= idx.first(pid)) {
            return match idx.find(pid, off) {
                Some(pos) => Ok((self.active.as_ref().expect("an index has a segment").id, pos)),
                None => Err(SegError::NotFound),
            };
        }
        let id = self.sealed_for(pid, off)?;
        match self.sealed_index(id)?.find(pid, off) {
            Some(pos) => Ok((id, pos)),
            None => Err(SegError::NotFound),
        }
    }

    fn sealed_for(&mut self, pid: u32, off: u64) -> Result<u64> {
        // Go's sort.Search: the first sealed segment whose first offset for the partition is beyond `off`. Go asks
        // each segment's index for that offset, and so loads the indexes its search passes through; with more
        // sealed segments than the cache holds, a read of an offset far from the last one loaded several and
        // pushed out as many. Here the first offsets are kept for every sealed segment (`sealed_first`), and the
        // one index a read needs is that of the segment it lands in.
        let (mut low, mut high) = (0, self.ids.len());
        while low < high {
            let middle = (low + high) / 2;
            if self.sealed_first(self.ids[middle], pid)? > off {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        let Some(i) = low.checked_sub(1) else {
            return Err(SegError::NotFound);
        };
        let id = self.ids[i];
        Ok(id)
    }

    // Independent of producer-ID cache admission. Missing/bad hints use the
    // normal one-segment repair path, never a producer-ID lookup.
    pub(crate) fn locate_checked(&mut self, pid: u32, off: u64) -> Result<(u64, i64)> {
        if self.idx.as_ref().is_some_and(|idx| off >= idx.first(pid)) {
            return self.locate(pid, off);
        }
        let id = self.sealed_for(pid, off)?;
        let key = (id, pid);
        if let Some(entry) = self.locations.parts.get_mut(&key) {
            self.locations.tick = self.locations.tick.wrapping_add(1);
            entry.0 = self.locations.tick;
            return entry.1.find(off).map(|pos| (id, pos)).ok_or(SegError::NotFound);
        }
        if let Some(x) = self.cache.get(&id) {
            return x.find(pid, off).map(|pos| (id, pos)).ok_or(SegError::NotFound);
        }
        match self.sparse_part(id, pid) {
            Ok(part) => {
                let pos = part.find(off).ok_or(SegError::NotFound)?;
                self.locations.insert(key, part);
                Ok((id, pos))
            }
            Err(_) => self
                .sealed_index(id)?
                .find(pid, off)
                .map(|pos| (id, pos))
                .ok_or(SegError::NotFound),
        }
    }

    /// Registers a reader of a sealed segment. False when the segment was retired.
    pub(crate) fn pin(&mut self, id: u64) -> bool {
        self.pins.acquire(id)
    }

    /// A reader is done; a retired segment's files go with its last reader.
    pub(crate) fn unpin(&mut self, id: u64) {
        if self.pins.release(id) {
            self.remove_segment_files(id);
        }
    }

    fn remove_segment_files(&self, id: u64) {
        for name in [seg_name(id), idx_name(id), filter_name(id), ident_name(id)] {
            let _ = crate::journal::remove(&join(&self.dir, name));
        }
    }

    /// Takes a sealed segment out of the log. Its files go now, or when its last reader is done.
    pub(crate) fn retire(&mut self, id: u64) {
        if let Some(filters) = self.filters.as_mut() {
            filters.remove(id);
        }
        self.directory = Default::default();
        self.ids.retain(|k| *k != id);
        self.locations.retire(id);
        self.firsts.remove(&id);
        if let Some(x) = self.cache.remove(&id) {
            self.cache_id_bytes -= id_table_bytes(&x);
        }
        self.cache_order.retain(|k| *k != id);
        if self.pins.retire(id) {
            self.remove_segment_files(id);
        }
    }

    pub(crate) fn read_record(&mut self, pid: u32, off: u64) -> Result<OwnedRecord> {
        let (id, pos) = self.locate(pid, off)?;
        self.read_located_record(id, pos, pid, off)
    }

    /// Reads forward from `pos` in segment `id` to the record of partition `pid` at offset `off`.
    pub(crate) fn read_located_record(&mut self, id: u64, pos: i64, pid: u32, off: u64) -> Result<OwnedRecord> {
        if let Some(active) = self.active.as_ref().filter(|a| a.id == id) {
            return read_record_in(&active.file, active.end, id, pos, pid, off);
        }
        if !self.pin(id) {
            return Err(SegError::Gone);
        }
        let found = Sealed::open(&join(&self.dir, seg_name(id)), id)
            .map(|file| (file.len, file))
            .map_err(SegError::Io)
            .and_then(|(size, file)| read_record_in(&file, size, id, pos, pid, off));
        self.unpin(id);
        found
    }

    /// Writes a sealed segment's filter file and keeps the filter in memory. Go's `rememberFilter`.
    pub(crate) fn remember_filter(&mut self, id: u64, x: &SegIndex) -> io::Result<()> {
        let filter = make_id_filter(&x.ids);
        let info = x.footer;
        let mut b = b"DOSTBLM2".to_vec();
        for v in [id, info.size, info.last_pos] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&info.last_crc.to_le_bytes());
        b.extend_from_slice(&filter.0);
        let check = crc32c::checksum(&b);
        b.extend_from_slice(&check.to_le_bytes());
        if let Some(filters) = self.filters.as_mut() {
            filters.put(id, filter);
        }
        self.write_hint(&filter_name(id), &b)?;
        // The identity hint only ever stands for a full check that passed, here made once at the seal, so that the
        // first lookup after a start does not open the segment.
        if check_index_segment_in(&self.dir, id, info).is_ok() {
            let firsts = first_offsets(x);
            let _ = write_ident(&self.dir, id, u64::from(check), Some(&firsts[..]));
        }
        Ok(())
    }

    /// Reads a sealed segment's filter file and checks it against the segment. Go's `readFilter`.
    pub fn read_filter(&self, id: u64) -> Result<IdFilter> {
        read_filter_in(&self.dir, id)
    }

    /// Reads the filters of `ids` that are not in memory, several at the same time, and keeps them, the newest
    /// first and no more than the cache holds. After a start none is in memory, and the first lookup of an ID
    /// goes through every sealed segment: read one after the other, their files cost a wait for the disk each,
    /// which grows with the number of segments. A filter that cannot be read is left to the lookup, which reads
    /// it again and else uses the segment's index, as it did before. Not in Go, which reads them one by one.
    fn read_filters_at_once(&mut self, ids: &[u64]) {
        let Some(filters) = self.filters.as_ref() else {
            return;
        };
        let missing: Vec<u64> = ids
            .iter()
            .rev()
            .copied()
            .filter(|id| filters.get(*id).is_none())
            .collect();
        if missing.len() < 2 {
            return;
        }
        let next = AtomicUsize::new(0);
        let read_bytes = AtomicUsize::new(0);
        let dir = self.dir.as_path();
        let mut read: Vec<Option<IdFilter>> = (0..missing.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            let reader = || {
                let mut got = Vec::new();
                // Past the cache's size a reader takes no other segment: what it would read would push out
                // what was read here.
                while read_bytes.load(Ordering::Relaxed) < FILTER_CACHE_BYTES {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(id) = missing.get(k) else { break };
                    if let Ok(f) = read_filter_in(dir, *id) {
                        read_bytes.fetch_add(f.0.len(), Ordering::Relaxed);
                        got.push((k, f));
                    }
                }
                got
            };
            // A reader that cannot be started is not needed: those that started take its segments, and with
            // none started the lookup reads them itself.
            let readers: Vec<_> = (0..FILTER_READERS.min(missing.len()))
                .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, reader).ok())
                .collect();
            for r in readers {
                if let Ok(got) = r.join() {
                    for (k, f) in got {
                        read[k] = Some(f);
                    }
                }
            }
        });
        let filters = self.filters.as_mut().expect("checked above");
        let mut kept = 0;
        for (id, f) in missing.iter().zip(read) {
            let Some(f) = f else { continue };
            kept += f.0.len();
            if kept > FILTER_CACHE_BYTES {
                break;
            }
            filters.put(*id, f);
            self.filters_read_at_once += 1;
        }
    }

    /// Loads every sealed segment's filter, from its file or else from its index, writing the file then. Before
    /// each segment it asks `go_on`, and stops with `false` when that says no. Go's `PrepareIDFilters`, for the
    /// log; the node checks that it is open, and its context between segments.
    pub(crate) fn prepare_id_filters(&mut self, go_on: &mut dyn FnMut() -> bool) -> Result<bool> {
        self.check_failed()?;
        for id in self.ids.clone() {
            if !go_on() {
                return Ok(false);
            }
            if let Ok(f) = self.read_filter(id) {
                self.filters.get_or_insert_with(IdFilterCache::default).put(id, f);
                continue;
            }
            let x = self.sealed_index(id)?;
            self.filters.get_or_insert_with(IdFilterCache::default);
            self.remember_filter(id, &x)?;
        }
        Ok(true)
    }

    /// Visits every record whose message ID hashes as `id` does in partition `pid`: the active segment first, then
    /// the newest `window` sealed segments from the newest back. `visit` gets the segment, the offset and the
    /// index it came from, and returns true to stop. A filter that says the ID is not in a segment spares the
    /// lookup in its index. Go's `findIDs`.
    pub(crate) fn find_ids(
        &mut self,
        pid: u32,
        id: &[u8],
        window: usize,
        visit: &mut dyn FnMut(u64, u64, &SegIndex, &SegReader<'_>) -> bool,
    ) -> Result<()> {
        let h = id_hash(pid, id);
        let mut stop = false;
        if let (Some(idx), Some(active)) = (self.idx.as_ref(), self.active.as_ref()) {
            let reader = SegReader {
                dir: &self.dir,
                active: Some(active),
            };
            idx.ids.lookup(h, |off| {
                stop = visit(active.id, off, idx, &reader);
                stop
            });
            if stop {
                return Ok(());
            }
        }
        if self.filters.is_some() && (self.route_filters || self.ids.len() >= 16) && window == self.ids.len() {
            for segment in self.candidates(mix_filter_hash(h))? {
                self.id_probes += 1;
                let x = self.sealed_index(segment)?;
                let reader = SegReader {
                    dir: &self.dir,
                    active: self.active.as_ref(),
                };
                x.ids.lookup(h, |off| {
                    stop = visit(segment, off, &x, &reader);
                    stop
                });
                if stop {
                    break;
                }
            }
            return Ok(());
        }
        let mixed = mix_filter_hash(h);
        let ids = self.ids.clone();
        let all_resident = self
            .filters
            .as_mut()
            .is_some_and(|filters| filters.ordered_filters(&ids));
        if !all_resident && self.filters.is_some() {
            self.read_filters_at_once(&ids[ids.len().saturating_sub(window)..]);
        }
        for k in (ids.len().saturating_sub(window)..ids.len()).rev() {
            if all_resident {
                let filters = self.filters.as_ref().expect("checked above");
                if !filters.ordered.as_ref().expect("checked above")[k].contains(mixed) {
                    continue;
                }
            } else if self.filters.is_some() {
                if self.filters.as_ref().and_then(|f| f.get(ids[k])).is_none() {
                    if let Ok(loaded) = self.read_filter(ids[k]) {
                        self.filters.as_mut().expect("checked above").put(ids[k], loaded);
                    }
                }
                let absent = self
                    .filters
                    .as_ref()
                    .and_then(|f| f.get(ids[k]))
                    .is_some_and(|f| !f.contains(mixed));
                if absent {
                    continue;
                }
            }
            self.id_probes += 1;
            let x = self.sealed_index(ids[k])?;
            if self.filters.as_ref().is_some_and(|f| f.get(ids[k]).is_none()) {
                let _ = self.remember_filter(ids[k], &x);
            }
            let reader = SegReader {
                dir: &self.dir,
                active: self.active.as_ref(),
            };
            x.ids.lookup(h, |off| {
                stop = visit(ids[k], off, &x, &reader);
                stop
            });
            if stop {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Reads records for a visitor of [`SegLog::find_ids`], which holds the log while it visits. Go's visitor calls
/// `readLocatedRecord` on the log itself; a segment cannot be retired during the visit, so no pin is taken.
pub struct SegReader<'a> {
    dir: &'a Path,
    active: Option<&'a Segment>,
}

impl SegReader<'_> {
    /// Reads forward from `pos` in segment `id` to the record of partition `pid` at offset `off`.
    pub fn read(&self, id: u64, pos: i64, pid: u32, off: u64) -> Result<OwnedRecord> {
        if let Some(active) = self.active.filter(|a| a.id == id) {
            return read_record_in(&active.file, active.end, id, pos, pid, off);
        }
        let file = Sealed::open(&join(self.dir, seg_name(id)), id)?;
        let size = file.len;
        read_record_in(&file, size, id, pos, pid, off)
    }
}

#[cfg(test)]
thread_local! {
    /// How many records this thread has asked a segment for by their place. A test of a lookup counts them.
    pub(crate) static RECORD_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn read_record_in(
    file: &dyn Source,
    size: i64,
    id: u64,
    pos: i64,
    pid: u32,
    off: u64,
) -> Result<OwnedRecord> {
    read_record_chunk(file, size, id, pos, pid, off, 16 << 10)
}

pub(crate) fn read_record_chunk(
    file: &dyn Source,
    size: i64,
    id: u64,
    pos: i64,
    pid: u32,
    off: u64,
    chunk: usize,
) -> Result<OwnedRecord> {
    #[cfg(test)]
    RECORD_READS.with(|reads| reads.set(reads.get() + 1));
    let mut reader = FrameReader::new(file, size, chunk);
    reader.point = true;
    let mut at = pos;
    while at < size {
        let (typ, body, n) = match reader.next(at) {
            Ok(frame) => frame,
            Err(e) => return corrupt(id, at, e),
        };
        if typ == F3_RECORD {
            let rec = match parse_record3(&reader.buf[body]) {
                Ok(rec) => rec,
                Err(e) => return corrupt(id, at, e),
            };
            if rec.partition == pid {
                if rec.offset == off {
                    return Ok(OwnedRecord {
                        partition: rec.partition,
                        offset: rec.offset,
                        time: rec.time,
                        key: rec.key.to_vec(),
                        id: rec.id.to_vec(),
                        value: rec.value.to_vec(),
                    });
                }
                if rec.offset > off {
                    break;
                }
            }
        }
        at += n as i64;
    }
    Err(SegError::NotFound)
}

impl From<ReplayError> for SegError {
    fn from(e: ReplayError) -> SegError {
        match e {
            ReplayError::Frame(e) => SegError::Frame(e),
            ReplayError::Checkpoint(e) => SegError::Checkpoint(e),
            ReplayError::Log(e) | ReplayError::Disagrees(e) => SegError::Log(e),
        }
    }
}

/// Whether a hint's footer describes segment `id` in `dir` as it is: its ID, its size, and its last frame. A
/// function of the directory alone, so that filters can be read on several threads (`read_filters_at_once`).
fn check_index_segment_in(dir: &Path, id: u64, info: IdxFooterInfo) -> Result<()> {
    let segment = Sealed::open(&join(dir, seg_name(id)), id)?;
    let size = segment.len as u64;
    if info.segment != id || info.size != size || info.last_pos < SEG_HEADER_SIZE as u64 || info.last_pos >= info.size {
        return Err(SegError::IdxInvalid(format!(
            "it describes segment {} of {} bytes, not segment {id} of {size}",
            info.segment, info.size
        )));
    }
    let mut reader = FrameReader::new(&segment, size as i64, 0);
    let matches = match reader.next(info.last_pos as i64) {
        Ok((_, _, n)) => info.last_pos + n as u64 == size && reader.body_check(info.last_pos as i64) == info.last_crc,
        Err(_) => false,
    };
    if !matches {
        return Err(SegError::IdxInvalid("the last frame does not match the segment".into()));
    }
    Ok(())
}

/// The name of the hint that says which file of segment `id` its filter was last checked against. Not in Go, which
/// reads only `seg-*.log` names, removes only `seg-*.tmp` leftovers and leaves every other name alone.
pub(crate) fn ident_name(id: u64) -> String {
    format!("seg-{id:016x}.ident")
}

/// The segment ID of an identity hint's name.
pub(crate) fn parse_ident_name(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("seg-")?.strip_suffix(".ident")?;
    if hex.len() != 16 || !hex.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

/// The first form of the hint (version 1): the segment's identity and the checksum of its filter, 40 bytes.
const IDENT_MAGIC: &[u8; 8] = b"DOSTIDN1";
const IDENT_SIZE: usize = 40;
/// The second form (version 2) adds the segment's first offsets: the magic, the identity (24 bytes), the filter's
/// checksum as eight bytes (`NO_FILTER` when the hint holds the offsets alone), the number of pairs (four bytes),
/// each pair a partition (four bytes) and its first offset (eight), and a checksum of all of it. A reader of the
/// first form takes it for no hint at all (its size and its magic differ) and checks the filter in full.
const IDENT2_MAGIC: &[u8; 8] = b"DOSTIDN2";
const IDENT2_HEADER: usize = 44;
const NO_FILTER: u64 = u64::MAX;

/// Full checks of a filter against its segment, for tests: the identity hint saves one when it matches.
#[cfg(test)]
pub(crate) static FILTER_FULL_CHECKS: AtomicUsize = AtomicUsize::new(0);

/// Segment `id`'s file as the file system names it, by `stat` alone: its inode, its size and its modification time
/// in nanoseconds. Writing, cutting or replacing the file changes at least one of them.
fn seg_identity(dir: &Path, id: u64) -> io::Result<[u64; 3]> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(join(dir, seg_name(id)))?;
    let mtime = (m.mtime() as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(m.mtime_nsec() as u64);
    Ok([m.ino(), m.size(), mtime])
}

/// What a valid identity hint says: the checksum of the filter it names (`NO_FILTER` for none) and, in the second
/// form, the segment's first offsets, one pair for each partition, the partitions in order.
struct Ident {
    filter: u64,
    firsts: Option<Vec<(u32, u64)>>,
}

/// Writes the identity hint of segment `id`: the segment's identity now, the checksum of the filter that was
/// checked against it and, when they are given, the segment's first offsets (the second form; without them, the
/// first). A hint, so not synced: one that is lost or torn by a crash matches nothing, and the filter is then
/// checked in full again, the first offsets from the index.
fn write_ident(dir: &Path, id: u64, filter: u64, firsts: Option<&[(u32, u64)]>) -> io::Result<()> {
    let mut b = match firsts {
        Some(_) => IDENT2_MAGIC.to_vec(),
        None => IDENT_MAGIC.to_vec(),
    };
    for v in seg_identity(dir, id)? {
        b.extend_from_slice(&v.to_le_bytes());
    }
    match firsts {
        None => {
            let Ok(check) = u32::try_from(filter) else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            b.extend_from_slice(&check.to_le_bytes());
        }
        Some(firsts) => {
            b.extend_from_slice(&filter.to_le_bytes());
            b.extend_from_slice(&(firsts.len() as u32).to_le_bytes());
            for (partition, first) in firsts {
                b.extend_from_slice(&partition.to_le_bytes());
                b.extend_from_slice(&first.to_le_bytes());
            }
        }
    }
    let check = crc32c::checksum(&b);
    b.extend_from_slice(&check.to_le_bytes());
    let (tmp, path) = (join(dir, format!("{}.tmp", ident_name(id))), join(dir, ident_name(id)));
    let _ = crate::journal::remove(&tmp);
    let file = create_new(&tmp)?;
    let written = file.write_all_at(&b, 0).and_then(|()| std::fs::rename(&tmp, &path));
    drop(file);
    if written.is_err() {
        let _ = crate::journal::remove(&tmp);
    }
    written
}

/// Segment `id`'s identity hint when it is whole, of either form, and names the segment's file as it is now.
/// Anything else, a missing or damaged hint included, is none.
fn read_ident(dir: &Path, id: u64) -> Option<Ident> {
    let b = std::fs::read(join(dir, ident_name(id))).ok()?;
    let (filter, firsts) = if b.len() == IDENT_SIZE && &b[..8] == IDENT_MAGIC {
        if le32(&b[36..]) != crc32c::checksum(&b[..36]) {
            return None;
        }
        (u64::from(le32(&b[32..])), None)
    } else if b.len() >= IDENT2_HEADER + 4 && &b[..8] == IDENT2_MAGIC {
        let end = b.len() - 4;
        let count = le32(&b[40..]) as usize;
        if le32(&b[end..]) != crc32c::checksum(&b[..end]) || end - IDENT2_HEADER != count.checked_mul(12)? {
            return None;
        }
        let pairs: Vec<(u32, u64)> = (0..count)
            .map(|i| {
                (
                    le32(&b[IDENT2_HEADER + 12 * i..]),
                    le64(&b[IDENT2_HEADER + 12 * i + 4..]),
                )
            })
            .collect();
        if !pairs.windows(2).all(|w| w[0].0 < w[1].0) {
            return None;
        }
        (le64(&b[32..]), Some(pairs))
    } else {
        return None;
    };
    let now = seg_identity(dir, id).ok()?;
    (now == [le64(&b[8..]), le64(&b[16..]), le64(&b[24..])]).then_some(Ident { filter, firsts })
}

/// Puts the segment's first offsets into its identity hint, keeping the filter it names: a hint with no offsets, or
/// other ones, is written again; one that has them is left alone. When there is no hint the offsets are written
/// alone, naming no filter. A hint: a failure to write it changes nothing but the next start's cost.
fn keep_firsts_in_ident(dir: &Path, id: u64, firsts: &[(u32, u64)]) {
    let filter = match read_ident(dir, id) {
        Some(Ident { firsts: Some(kept), .. }) if kept == firsts => return,
        Some(ident) => ident.filter,
        None => NO_FILTER,
    };
    let _ = write_ident(dir, id, filter, Some(firsts));
}

/// Reads segment `id`'s filter file in `dir` and checks it against the segment. Go's `readFilter`. When the identity
/// hint names the segment's file as it is now and this very filter, the check made when the hint was written stands,
/// and the segment is not opened; otherwise the check is made in full, and the hint written again when it passes.
fn read_filter_in(dir: &Path, id: u64) -> Result<IdFilter> {
    let file = File::open(join(dir, filter_name(id)))?;
    let size = file.metadata()?.len() as usize;
    if !(40..=MAX_FILTER_BYTES + 40).contains(&size) {
        return Err(SegError::IdxInvalid(String::new()));
    }
    let mut b = vec![0u8; size];
    if read_full_at(&file, &mut b, 0)? != size {
        return Err(SegError::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    let end = size - 4;
    if &b[..8] != b"DOSTBLM2" || le32(&b[end..]) != crc32c::checksum(&b[..end]) {
        return Err(SegError::IdxInvalid(String::new()));
    }
    let info = IdxFooterInfo {
        segment: le64(&b[8..]),
        size: le64(&b[16..]),
        last_pos: le64(&b[24..]),
        last_crc: le32(&b[32..]),
    };
    let filter_check = le32(&b[end..]);
    let ident = read_ident(dir, id);
    if !ident
        .as_ref()
        .is_some_and(|ident| ident.filter == u64::from(filter_check))
    {
        #[cfg(test)]
        FILTER_FULL_CHECKS.fetch_add(1, Ordering::Relaxed);
        check_index_segment_in(dir, id, info)?;
        // The first offsets the hint had stay in it: they describe the segment, not the filter.
        let kept = ident.and_then(|ident| ident.firsts);
        let _ = write_ident(dir, id, u64::from(filter_check), kept.as_deref());
    }
    Ok(IdFilter(b[36..end].to_vec()))
}

// Sparse hints only. No IDs, payloads or live file descriptors survive here.
// The byte ceiling covers array storage and the count bound limits map metadata.
#[derive(Default, Debug)]
struct LocationCache {
    parts: HashMap<(u64, u32), (u64, IdxPart)>,
    bytes: usize,
    tick: u64,
}
impl LocationCache {
    fn insert(&mut self, key: (u64, u32), part: IdxPart) {
        const BUDGET: usize = 4 << 20;
        let bytes = part.array_bytes();
        if bytes > BUDGET {
            return;
        }
        while self.bytes + bytes > BUDGET || self.parts.len() >= 256 {
            let victim = *self.parts.iter().min_by_key(|(_, v)| v.0).expect("cache has entries").0;
            self.bytes -= self.parts.remove(&victim).unwrap().1.array_bytes();
        }
        self.tick = self.tick.wrapping_add(1);
        self.bytes += bytes;
        self.parts.insert(key, (self.tick, part));
    }
    fn retire(&mut self, id: u64) {
        self.parts.retain(|&(seg, _), (_, part)| {
            if seg == id {
                self.bytes -= part.array_bytes();
                false
            } else {
                true
            }
        });
    }
}

// Serialize route identity capture and retention with any replacement.
// A pinned descriptor continues reading the old immutable inode.
impl SegLog {
    pub(crate) fn finish_packing(&mut self) -> Result<()> {
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        if let Some(task) = self.packing.take() {
            #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
            let _wait = probe::timer(14);
            #[cfg(all(feature = "codec-probe", any(feature = "sealed-lz4", feature = "sealed-zstd")))]
            probe::add(15, 1);
            task.join()
                .unwrap_or_else(|_| Err(io::Error::other("pack worker panicked")))
                .map_err(|e| self.fail(e.into()))?;
        }
        Ok(())
    }
}
