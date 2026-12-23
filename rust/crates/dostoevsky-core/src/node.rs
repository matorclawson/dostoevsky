//! The node: one open store, legacy or segmented. Mirrors `node.go`.
//!
//! Go's `Node` guards its state with a read-write lock and wakes the readers that wait on a partition by closing a
//! channel the partition's stream holds. Here the state is [`Inner`] behind a read-write lock, and a waiter sleeps
//! on one condition of the node: every change wakes every waiter, and each looks again, as Go's waiters do after
//! their channel closes. Go's `context.Context` is [`Context`]: a deadline, a flag to cancel, or neither.

use crate::entry::{Checkpoint, Entry};
use crate::errors::{Error, Kind, Result};
use crate::id_index::{producer_id_hash, IdIndex};
use crate::journal::{self, open_journal, Journal, JournalError, Truncation, MAX_FRAME};
use crate::location_index::{self, LocationIndex};
use crate::publish_batch::Publication;
use crate::publish_queue::PublishQueue;
use crate::seam;
use crate::seglayer::{SegError, SegLog};
use crate::upgrade::{legacy_only, upgrade_required};
use dostoevsky_format::frame3::{nanos_to_time, Frame3Error};
use dostoevsky_format::gobind::Slice;
use dostoevsky_format::gotime::Instant;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

pub use crate::entry::{Config, Record};

/// The most bytes a value, or a group's state, may hold. Go's `MaxValue`.
pub const MAX_VALUE: usize = 1 << 20;

/// How many direct locations a stream keeps before it packs them. Go's `locationStride`.
const LOCATION_STRIDE: usize = 32;

// ----- the errors a caller can test for, with Go's texts -----

pub fn invalid() -> Error {
    Error::new(Kind::Invalid, "invalid argument")
}
pub fn not_owner() -> Error {
    Error::new(Kind::Owner, "partition belongs to another node")
}
pub fn limit() -> Error {
    Error::new(Kind::Limit, "size limit exceeded")
}
pub fn closed() -> Error {
    Error::new(Kind::Closed, "node closed")
}
pub fn conflict() -> Error {
    Error::new(Kind::Conflict, "checkpoint or message ID conflict")
}
pub fn expired() -> Error {
    Error::new(Kind::Expired, "offset expired by retention")
}
pub fn empty() -> Error {
    Error::new(Kind::Empty, "offset at end of log")
}
/// Go's `ErrJournalFull`, which is also `ErrLimit`.
pub fn journal_full() -> Error {
    Error::new(Kind::JournalFull, "size limit exceeded: the journal is at its size cap").also(Kind::Limit)
}

/// What Go's `fmt.Errorf("...%w", err)` gives for an error of the journal.
pub(crate) fn from_journal(e: JournalError) -> Error {
    let message = e.to_string();
    match e {
        JournalError::Full => journal_full(),
        JournalError::Limit => limit(),
        JournalError::IncompleteBackup(_) => Error::new(Kind::IncompleteBackup, message),
        JournalError::Marshal(_) => Error::other(message),
        _ => Error::other(message),
    }
}

/// The same for an error of the segment layer.
pub(crate) fn from_seg(e: SegError) -> Error {
    let message = e.to_string();
    match e.root() {
        SegError::Corrupt(_) | SegError::CorruptLog(_) => Error::new(Kind::CorruptLog, message),
        SegError::Frame(Frame3Error::Limit) => limit(),
        SegError::Checkpoint(dostoevsky_format::checkpoint3::CheckpointError::Limit) => limit(),
        _ => Error::other(message),
    }
}

pub fn from_io(e: std::io::Error) -> Error {
    Error::other(crate::errors::go_io_text(&e))
}

/// An error of the system on a path, with Go's wording: the operation, the path, and the system's own words.
pub(crate) fn path_error(op: &str, path: &Path, e: &std::io::Error) -> Error {
    Error::other(format!("{op} {}: {}", path.display(), crate::errors::go_io_text(e)))
}

// ----- Go's context -----

/// What Go's `context.Context` gives the engine: whether the caller has given up. The zero value never does.
#[derive(Debug, Clone, Default)]
pub struct Context {
    deadline: Option<std::time::Instant>,
    cancelled: Option<Arc<Cancelled>>,
}

/// Entries under a number of their own each, so that one is taken out without a search for it: a thousand
/// sleepers that leave at one time each pay for themselves and not for the others.
#[derive(Debug)]
struct Keyed<T> {
    next: u64,
    of: BTreeMap<u64, T>,
}

impl<T> Default for Keyed<T> {
    fn default() -> Self {
        Keyed {
            next: 0,
            of: BTreeMap::new(),
        }
    }
}

impl<T> Keyed<T> {
    /// Keeps `entry` and returns the number it is taken out by. A number is given once.
    fn put(&mut self, entry: T) -> u64 {
        self.next += 1;
        self.of.insert(self.next, entry);
        self.next
    }

    fn take(&mut self, key: u64) -> Option<T> {
        self.of.remove(&key)
    }

    /// Every entry, and none is left.
    fn take_all(&mut self) -> BTreeMap<u64, T> {
        std::mem::take(&mut self.of)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.of.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.of.is_empty()
    }
}

/// Whether a context has been cancelled, and who sleeps until it is: Go's `ctx.Done()`, which a waiter selects
/// on beside what it waits for.
#[derive(Debug, Default)]
struct Cancelled {
    flag: AtomicBool,
    /// Those who sleep with this context: for each, the node's count of changes, whose lock it sleeps with,
    /// and the condition that wakes it and nobody else.
    sleepers: Mutex<Keyed<(Arc<Changed>, Arc<Condvar>)>>,
    /// The contexts made below this one that are still in use: they end when this one does.
    children: Mutex<Vec<std::sync::Weak<Cancelled>>>,
}

impl Cancelled {
    /// Ends this context and those below it, and wakes those who sleep until one of them ends.
    fn end(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let sleepers: Vec<_> = held(self.sleepers.lock()).of.values().cloned().collect();
        for (changed, own) in sleepers {
            // With the lock a sleeper holds from its look at the context until it sleeps, so that none sleeps
            // through this. Only the sleepers of this context are woken: the others of the node sleep on.
            let _count = held(changed.count.lock());
            own.notify_all();
        }
        let children = std::mem::take(&mut *held(self.children.lock()));
        for child in children.iter().filter_map(std::sync::Weak::upgrade) {
            child.end();
        }
    }
}

/// Cancels the context it was made with.
#[derive(Debug, Clone)]
pub struct Cancel(Arc<Cancelled>);

impl Cancel {
    /// Ends the context and wakes those who sleep until it ends.
    pub fn cancel(&self) {
        self.0.end();
    }
}

/// A sleeper's entry among those a cancellation wakes; dropping it takes the entry out.
struct Sleeping<'a> {
    /// The context's list and the entry's number in it.
    of: Option<(&'a Arc<Cancelled>, u64)>,
}

impl Drop for Sleeping<'_> {
    fn drop(&mut self) {
        if let Some((cancelled, key)) = self.of {
            held(cancelled.sleepers.lock()).take(key);
        }
    }
}

impl Context {
    /// Go's `context.Background()`.
    pub fn background() -> Context {
        Context::default()
    }

    /// A context that ends after `after`.
    pub fn with_timeout(after: Duration) -> Context {
        Context {
            deadline: Some(std::time::Instant::now() + after),
            cancelled: None,
        }
    }

    /// A context that ends when the returned handle is told to.
    pub fn with_cancel() -> (Context, Cancel) {
        let flag = Arc::new(Cancelled::default());
        (
            Context {
                deadline: None,
                cancelled: Some(flag.clone()),
            },
            Cancel(flag),
        )
    }

    /// A context that ends when this one does, and when the returned handle is told to. Go's
    /// `context.WithCancel` with this as the parent.
    pub fn child(&self) -> (Context, Cancel) {
        let own = Arc::new(Cancelled::default());
        if let Some(parent) = &self.cancelled {
            {
                // Those no longer in use are dropped here, so the list is as long as the children in use.
                let mut children = held(parent.children.lock());
                children.retain(|c| c.strong_count() > 0);
                children.push(Arc::downgrade(&own));
            }
            // A parent that ended before the child was listed has not told it.
            if parent.flag.load(Ordering::SeqCst) {
                own.flag.store(true, Ordering::SeqCst);
            }
        }
        (
            Context {
                deadline: self.deadline,
                cancelled: Some(own.clone()),
            },
            Cancel(own),
        )
    }

    /// This context, ending at `at` as well, or at its own deadline if that is earlier. Go's
    /// `context.WithDeadline` with this as the parent.
    pub fn until(&self, at: std::time::Instant) -> Context {
        Context {
            deadline: Some(self.deadline.map_or(at, |own| own.min(at))),
            cancelled: self.cancelled.clone(),
        }
    }

    /// Go's `ctx.Deadline()`.
    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.deadline
    }

    /// Go's `ctx.Err()`, as a result.
    pub fn err(&self) -> Result<()> {
        if self.cancelled.as_ref().is_some_and(|c| c.flag.load(Ordering::SeqCst)) {
            return Err(Error::other("context canceled"));
        }
        if self.deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Err(Error::other("context deadline exceeded"));
        }
        Ok(())
    }

    /// How long is left to the deadline; `None` when there is none.
    fn left(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(std::time::Instant::now()))
    }

    /// Has a cancellation of this context wake the sleeper whose condition is `own` and whose lock is
    /// `changed`'s, for as long as what is returned lives. It is called before the look at the context that
    /// precedes a sleep.
    fn wakes(&self, changed: &Arc<Changed>, own: &Arc<Condvar>) -> Sleeping<'_> {
        Sleeping {
            of: self.cancelled.as_ref().map(|cancelled| {
                (
                    cancelled,
                    held(cancelled.sleepers.lock()).put((changed.clone(), own.clone())),
                )
            }),
        }
    }
}

// ----- the types of the interface -----

/// Go's `Partition`.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Partition {
    pub topic: String,
    pub number: i64,
}

impl Partition {
    pub fn new(topic: &str, number: i64) -> Partition {
        Partition {
            topic: topic.to_string(),
            number,
        }
    }

    pub(crate) fn key(&self) -> crate::logstate::Partition {
        crate::logstate::Partition {
            topic: self.topic.as_bytes().to_vec(),
            number: self.number,
        }
    }
}

/// Go's `Message`. A value of `None` is Go's nil slice, which a record keeps apart from an empty one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub key: String,
    pub value: Option<Vec<u8>>,
    pub id: String,
}

/// Go's `Position`: the next offset and the most recently committed processor state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Position {
    pub next: i64,
    pub state: Option<Vec<u8>>,
}

pub(crate) fn slice_of(bytes: Option<Vec<u8>>) -> Slice<u8> {
    let mut s = Slice::default();
    if let Some(b) = bytes {
        s.set(b);
    }
    s
}

pub(crate) fn bytes_of(s: &Slice<u8>) -> &[u8] {
    s.get().unwrap_or_default()
}

pub(crate) fn record_of(p: &Partition, m: Message, offset: i64, time: Instant) -> Record {
    Record {
        topic: p.topic.clone(),
        number: p.number,
        key: m.key,
        value: slice_of(m.value),
        id: m.id,
        offset,
        time,
        zone: 0,
    }
}

/// Go's `name` pattern: `^[a-zA-Z0-9_-]{1,96}$`.
pub(crate) fn valid_name(s: &str) -> bool {
    (1..=96).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn fnv32a(data: &[u8]) -> u32 {
    data.iter()
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

/// Go's `Config.validate`.
fn validate(c: &Config) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for n in c.nodes.get().unwrap_or_default() {
        if !valid_name(n) || !seen.insert(n.as_str()) {
            return Err(invalid());
        }
    }
    let topics = c.topics.as_deref().unwrap_or_default();
    if !seen.contains(c.node.as_str()) || topics.is_empty() {
        return Err(invalid());
    }
    for (t, n) in topics {
        if !(valid_name(t) || t == "*" && topics.len() == 1) || *n < 1 || *n > 65536 {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Go's `json.Marshal` of a `Config`.
pub(crate) fn config_json(c: &Config) -> Result<Vec<u8>> {
    let whole = Entry {
        config: Some(c.clone()),
        ..Default::default()
    }
    .marshal()
    .map_err(|e| Error::other(e.0))?;
    // `{"Config":` and the closing brace.
    Ok(whole[10..whole.len() - 1].to_vec())
}

/// Go's `json.Unmarshal` into a zero `Config`.
pub fn config_from_json(raw: &[u8]) -> Result<Config> {
    Config::from_json(raw).map_err(Error::other)
}

// ----- a legacy stream -----

fn loc(l: journal::Location) -> location_index::Location {
    location_index::Location { at: l.at, size: l.size }
}

fn jloc(l: location_index::Location) -> journal::Location {
    journal::Location { at: l.at, size: l.size }
}

#[derive(Debug, Default)]
struct RecordTail {
    records: Vec<location_index::Location>,
    packed: Option<LocationIndex>,
    ids: Option<IdIndex>,
}

/// What the node keeps in memory for a partition of a legacy journal. Go's `stream`, without the two fields a
/// segmented store uses (its state is read from the log state where Go keeps a pointer to it) and without the
/// waiters, which the node keeps.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    pub(crate) base: i64,
    first_id: String,
    first: location_index::Location,
    tail: Option<RecordTail>,
    pub(crate) groups: BTreeMap<String, Position>,
    /// A retention seed set `base`; further seeds for it may add groups.
    seeded: bool,
}

impl Stream {
    /// The stream retention builds for a partition: its new floor and its groups, and no records yet.
    pub(crate) fn rebuilt(base: i64, groups: BTreeMap<String, Position>) -> Stream {
        Stream {
            base,
            groups,
            ..Default::default()
        }
    }

    pub(crate) fn count(&self) -> i64 {
        if self.first.size == 0 {
            return 0;
        }
        match &self.tail {
            None => 1,
            Some(t) => match &t.packed {
                Some(packed) => 1 + packed.count(),
                None => 1 + t.records.len() as i64,
            },
        }
    }

    pub(crate) fn location(&self, index: i64) -> journal::Location {
        if index == 0 {
            return jloc(self.first);
        }
        let tail = self.tail.as_ref().expect("a stream with a second record has a tail");
        match &tail.packed {
            Some(packed) => jloc(packed.location(index - 1)),
            None => jloc(tail.records[index as usize - 1]),
        }
    }

    pub(crate) fn add_record_fields(&mut self, id: &str, offset: i64, at: journal::Location) {
        let at = loc(at);
        if self.first.size == 0 {
            (self.first, self.first_id) = (at, id.to_string());
            return;
        }
        let t = self.tail.get_or_insert_with(RecordTail::default);
        if t.packed.is_none() && t.records.len() == LOCATION_STRIDE {
            let mut packed = LocationIndex::default();
            for old in t.records.drain(..) {
                packed.append(old);
            }
            t.packed = Some(packed);
        }
        match t.packed.as_mut() {
            Some(packed) => packed.append(at),
            None => t.records.push(at),
        }
        if !id.is_empty() {
            t.ids
                .get_or_insert_with(IdIndex::default)
                .add(producer_id_hash(id), offset);
        }
    }

    /// The record already stored under a producer ID, if there is one. Go's `storedID`.
    fn stored_id(&self, j: &Journal, id: &str) -> Result<Option<Record>> {
        if id.is_empty() {
            return Ok(None);
        }
        if id == self.first_id {
            return read_record(j, jloc(self.first)).map(Some);
        }
        let Some(ids) = self.tail.as_ref().and_then(|t| t.ids.as_ref()) else {
            return Ok(None);
        };
        for offset in ids.offsets(producer_id_hash(id)) {
            let record = read_record(j, self.location(offset - self.base))?;
            if record.id == id {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }
}

/// Reads the record at a location. Go dereferences the entry's record without looking; an entry that is not a
/// record cannot be at a location the index holds.
fn read_record(j: &Journal, at: journal::Location) -> Result<Record> {
    j.read(at)
        .map_err(from_journal)?
        .record
        .ok_or_else(|| Error::other("the journal entry at a record's location is not a record"))
}

// ----- the node -----

/// The node's state. Go's `Node`, apart from the lock and the publish queue.
pub(crate) struct Inner {
    /// The segment log of a segmented store. It has a lock of its own, as Go's has, so that readers, who share
    /// the node's lock, can use its caches.
    pub(crate) segments: Option<Mutex<SegLog>>,
    pub(crate) roll_bytes: i64,
    /// The journal; `None` once the node is closed.
    pub(crate) j: Option<Journal>,
    pub(crate) cfg: Config,
    nodes: Vec<String>,
    topics: BTreeMap<String, i64>,
    pub(crate) streams: BTreeMap<Partition, Stream>,
    pub(crate) closed: bool,
    /// What opening cut off the end of the journal.
    pub(crate) truncated: Truncation,
    /// Caps the journal; see `set_journal_cap`.
    pub(crate) max_bytes: i64,
    /// The journal's size when the node was closed.
    pub(crate) closed_size: i64,
    /// The journal file the last retention replaced. It stays open until the next retention or the close, as in
    /// Go, so that a descriptor on it never comes to name another file.
    pub(crate) retired: Option<std::fs::File>,
    changed: Arc<Changed>,
}

/// What waiters sleep on: a count of changes, and each sleeper's own condition, which a change announces to
/// every one of them and a cancellation to its own. A sleeper is in the list from before it sleeps until a
/// change empties the list or the sleeper takes itself out, and the list is changed and read only with `count`
/// locked.
#[derive(Debug, Default)]
struct Changed {
    routes: crate::segmented_node::ReadRoutes,
    count: Mutex<u64>,
    sleepers: Mutex<Keyed<Arc<Condvar>>>,
    /// Those who are told of every change and do not sleep here (`Node::on_change`).
    told: Mutex<Keyed<Told>>,
    /// How often a sleeper has woken, for whatever reason. A test reads it.
    woken: std::sync::atomic::AtomicU64,
}

/// What is called at a change.
struct Told(Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Told")
    }
}

/// Keeps a call of [`Node::on_change`] in force; dropping it ends the calls.
#[derive(Debug)]
pub struct Telling {
    changed: Arc<Changed>,
    key: u64,
}

impl Drop for Telling {
    fn drop(&mut self) {
        held(self.changed.told.lock()).take(self.key);
    }
}

fn held<T>(r: std::result::Result<T, std::sync::PoisonError<T>>) -> T {
    r.unwrap_or_else(|e| e.into_inner())
}

/// One open store. Go's `Node`.
pub struct Node {
    pub(crate) inner: RwLock<Inner>,
    changed: Arc<Changed>,
    pub(crate) publishes: PublishQueue,
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Node")
    }
}

impl Inner {
    pub(crate) fn invalidate_routes(&self) {
        self.changed.routes.clear();
    }
    /// Wakes every waiter. Go's `stream.signal`, for the whole node.
    pub(crate) fn signal(&self) {
        let mut count = held(self.changed.count.lock());
        *count += 1;
        // Every sleeper leaves at a change, so the list is emptied here and none of them has to look for
        // itself in it.
        for own in held(self.changed.sleepers.lock()).take_all().into_values() {
            own.notify_all();
        }
        for told in held(self.changed.told.lock()).of.values() {
            (told.0)();
        }
    }

    pub(crate) fn journal(&self) -> &Journal {
        self.j.as_ref().expect("an open node has a journal")
    }

    pub(crate) fn journal_mut(&mut self) -> &mut Journal {
        self.j.as_mut().expect("an open node has a journal")
    }

    /// The segment log, for a caller that holds the node's lock for reading.
    pub(crate) fn seg(&self) -> Option<MutexGuard<'_, SegLog>> {
        self.segments.as_ref().map(|m| held(m.lock()))
    }

    /// Runs `f` with the segment log beside the rest of the state. The caller holds the node's lock for writing.
    pub(crate) fn with_log<T>(&mut self, f: impl FnOnce(&mut Inner, &mut SegLog) -> T) -> T {
        let mut log = held(self.segments.take().expect("a segmented node").into_inner());
        let out = f(self, &mut log);
        self.segments = Some(Mutex::new(log));
        out
    }

    pub(crate) fn owner(&self, p: &Partition) -> Result<&str> {
        let count = self.partition_count(&p.topic);
        if p.number < 0 || p.number >= count {
            return Err(invalid());
        }
        if self.nodes.len() == 1 {
            return Ok(&self.nodes[0]);
        }
        let mut slot = p.number as u64;
        if self.topics.get("*").is_some_and(|n| *n > 0) {
            slot = slot.wrapping_add(u64::from(fnv32a(p.topic.as_bytes())));
        }
        Ok(&self.nodes[(slot % self.nodes.len() as u64) as usize])
    }

    pub(crate) fn partition_count(&self, t: &str) -> i64 {
        match self.topics.get("*") {
            Some(count) if *count > 0 => {
                if valid_name(t) {
                    *count
                } else {
                    0
                }
            }
            _ => self.topics.get(t).copied().unwrap_or(0),
        }
    }

    pub(crate) fn partition(&self, t: &str, key: &str) -> Result<Partition> {
        match self.partition_count(t) {
            0 => Err(invalid()),
            1 => Ok(Partition::new(t, 0)),
            c => Ok(Partition::new(t, i64::from(fnv32a(key.as_bytes()) % c as u32))),
        }
    }

    /// Where the partition's records begin and end. Go's `streamBounds`.
    pub(crate) fn stream_bounds(&self, p: &Partition) -> (i64, i64) {
        if let Some(log) = self.seg() {
            return Self::bounds_in(&log, p);
        }
        self.streams.get(p).map_or((0, 0), |s| (s.base, s.base + s.count()))
    }

    pub(crate) fn bounds_in(log: &SegLog, p: &Partition) -> (i64, i64) {
        let state = log.state();
        state
            .pid(&p.key())
            .and_then(|pid| state.part(pid))
            .map_or((0, 0), |ps| (ps.base, ps.next))
    }

    /// A group's position in a partition; the zero position when there is none.
    fn group(&self, p: &Partition, g: &str) -> Position {
        if let Some(log) = self.seg() {
            let state = log.state();
            return state
                .pid(&p.key())
                .and_then(|pid| state.part(pid))
                .and_then(|ps| ps.groups.get(g.as_bytes()))
                .map_or_else(Position::default, |pos| Position {
                    next: pos.next,
                    state: pos.state.clone(),
                });
        }
        self.streams
            .get(p)
            .and_then(|s| s.groups.get(g))
            .cloned()
            .unwrap_or_default()
    }

    /// The checks Go's `stream` makes before it hands out a partition's stream: the node is open and the
    /// partition is this node's.
    pub(crate) fn check_stream(&self, p: &Partition) -> Result<()> {
        if self.closed {
            return Err(closed());
        }
        if self.owner(p)? != self.cfg.node {
            return Err(not_owner());
        }
        Ok(())
    }

    /// Replays one Record frame from the fields replay needs. Go's `indexRecord`.
    fn index_record(&mut self, p: &Partition, offset: i64, id: &str, at: journal::Location) -> Result<()> {
        self.check_stream(p)?;
        let s = self.streams.entry(p.clone()).or_default();
        if offset != s.base + s.count() {
            return Err(conflict());
        }
        s.add_record_fields(id, offset, at);
        self.signal();
        Ok(())
    }

    /// Applies one journal entry to the index. Go's `index`.
    fn index(&mut self, e: &Entry, at: journal::Location) -> Result<()> {
        if let Some(seed) = &e.seed {
            let p = Partition::new(&seed.topic, seed.number);
            self.check_stream(&p)?;
            let s = self.streams.entry(p).or_default();
            if seed.base < 0 || s.count() != 0 {
                return Err(conflict());
            }
            if s.seeded {
                if s.base != seed.base {
                    return Err(conflict());
                }
            } else if s.base != 0 || !s.groups.is_empty() {
                return Err(conflict());
            }
            // A partition's groups may arrive in several seed frames of the same base. Go adds them in the order
            // of its map, which is no order, and stops at the first that is there already; here the order is that
            // of the names.
            let mut groups: Vec<_> = seed.groups.iter().flatten().collect();
            groups.sort_by(|a, b| a.0.cmp(&b.0));
            for (g, pos) in groups {
                if s.groups.contains_key(g) {
                    return Err(conflict());
                }
                s.groups.insert(
                    g.clone(),
                    Position {
                        next: pos.next,
                        state: pos.state.get().map(<[u8]>::to_vec),
                    },
                );
            }
            s.base = seed.base;
            s.seeded = true;
            return Ok(());
        }
        if let Some(r) = &e.record {
            return self.index_record(&Partition::new(&r.topic, r.number), r.offset, &r.id, at);
        }
        if let Some(c) = &e.check {
            let p = Partition::new(&c.topic, c.number);
            self.check_stream(&p)?;
            let s = self.streams.entry(p).or_default();
            let expected = c.expected.unwrap_or(c.next.wrapping_sub(1));
            let at_now = s.groups.get(&c.group).map_or(0, |pos| pos.next);
            if expected != at_now || c.next <= expected || c.next > s.base + s.count() {
                return Err(conflict());
            }
            s.groups.insert(
                c.group.clone(),
                Position {
                    next: c.next,
                    state: c.state.get().map(<[u8]>::to_vec),
                },
            );
            return Ok(());
        }
        if e.fence != 0 {
            return Ok(());
        }
        Err(Error::other("unknown journal entry"))
    }

    /// Writes one record. The caller holds the node's lock for writing. Go's `publishLocked`.
    pub(crate) fn publish_locked(&mut self, ctx: &Context, p: &Partition, m: Message) -> Result<Record> {
        if self.segments.is_some() {
            let item = Publication {
                topic: p.topic.clone(),
                message: m,
            };
            let mut records = self.publish_batch_locked(ctx, std::slice::from_ref(&item))?;
            return Ok(records.remove(0));
        }
        ctx.err()?;
        self.check_stream(p)?;
        let (base, count) = self.streams.get(p).map_or((0, 0), |s| (s.base, s.count()));
        if let Some(s) = self.streams.get(p) {
            if let Some(prior) = s.stored_id(self.journal(), &m.id)? {
                if prior.key != m.key || bytes_of(&prior.value) != m.value.as_deref().unwrap_or_default() {
                    return Err(conflict());
                }
                return Ok(prior);
            }
        }
        let r = record_of(p, m, base + count, nanos_to_time(seam::now_nanos()));
        let entry = Entry {
            record: Some(r),
            ..Default::default()
        };
        let ceiling = self.max_bytes;
        // A refused write keeps no memory of the partition: the stream is made only once a record is in it.
        let at = self
            .journal_mut()
            .append_within(&entry, ceiling)
            .map_err(from_journal)?;
        let r = entry.record.expect("set above");
        self.streams
            .entry(p.clone())
            .or_default()
            .add_record_fields(&r.id, r.offset, at);
        self.signal();
        Ok(r)
    }

    /// Go's `publishBatchLocked`.
    pub(crate) fn publish_batch_locked(&mut self, ctx: &Context, items: &[Publication]) -> Result<Vec<Record>> {
        if self.closed {
            return Err(closed());
        }
        if self.segments.is_some() {
            return self.with_log(|n, log| n.segment_batch(log, ctx, items));
        }
        self.journal().check().map_err(from_journal)?;
        let mut records: Vec<Record> = vec![Record::default(); items.len()];
        let mut seen: HashMap<(Partition, String), usize> = HashMap::new();
        let mut counts: BTreeMap<Partition, i64> = BTreeMap::new();
        let mut writes: Vec<(usize, journal::Location)> = Vec::new();
        let mut frames: Vec<u8> = Vec::new();
        let mut input_bytes = 0usize;
        let end = self.journal().end();
        for (i, item) in items.iter().enumerate() {
            ctx.err()?;
            let m = &item.message;
            let value = m.value.as_deref().unwrap_or_default();
            if value.len() > MAX_VALUE || m.key.len() > 4096 || m.id.len() > 256 {
                return Err(limit());
            }
            input_bytes += value.len() + m.key.len() + m.id.len() + item.topic.len();
            if input_bytes > MAX_FRAME {
                return Err(limit());
            }
            let p = self.partition(&item.topic, &m.key)?;
            if self.owner(&p)? != self.cfg.node {
                return Err(not_owner());
            }
            let s = self.streams.get(&p);
            let base = s.map_or(0, |s| s.base + s.count());
            if !m.id.is_empty() {
                let k = (p.clone(), m.id.clone());
                let prior = match (seen.get(&k), s) {
                    (Some(j), _) => Some(records[*j].clone()),
                    (None, Some(s)) => s.stored_id(self.journal(), &m.id)?,
                    (None, None) => None,
                };
                if let Some(prior) = prior {
                    if prior.key != m.key || bytes_of(&prior.value) != value {
                        return Err(conflict());
                    }
                    records[i] = prior;
                    continue;
                }
                seen.insert(k, i);
            }
            let count = counts.entry(p.clone()).or_default();
            records[i] = record_of(&p, m.clone(), base + *count, nanos_to_time(seam::now_nanos()));
            *count += 1;
            let start = frames.len();
            let entry = Entry {
                record: Some(std::mem::take(&mut records[i])),
                ..Default::default()
            };
            let appended = journal::append_encoded_frame(&mut frames, &entry, MAX_FRAME);
            records[i] = entry.record.expect("set above");
            appended.map_err(from_journal)?;
            writes.push((
                i,
                journal::Location {
                    at: end + start as i64 + 20,
                    size: (frames.len() - start - 20) as i64,
                },
            ));
        }
        if !writes.is_empty() {
            if self.max_bytes > 0 && end + frames.len() as i64 > self.max_bytes {
                return Err(journal_full()); // before any write: the whole batch is refused
            }
            self.journal_mut().write_frames(&frames).map_err(from_journal)?;
            for (i, at) in writes {
                let r = &records[i];
                self.index_record(&Partition::new(&r.topic, r.number), r.offset, &r.id.clone(), at)?;
            }
        }
        Ok(records)
    }
}

impl Node {
    /// Checks the topic lookup used by `Publish`, without reading or changing a store.
    /// Bindings use this to preserve Go's topic-before-size validation order for raw input.
    pub fn check_publish_topic(&self, topic: &str) -> Result<()> {
        self.read_lock().partition(topic, "").map(|_| ())
    }

    pub(crate) fn read_lock(&self) -> RwLockReadGuard<'_, Inner> {
        held(self.inner.read())
    }

    pub(crate) fn write_lock(&self) -> RwLockWriteGuard<'_, Inner> {
        held(self.inner.write())
    }

    /// Creates or recovers a node. A directory can have one open writer. Go's `Open`.
    pub fn open(dir: &Path, c: &Config) -> Result<Arc<Node>> {
        open_node_format(dir, c, false)
    }

    /// Creates an opt-in segmented store, or reopens one. An existing JSON journal requires an explicit copy
    /// into another directory. Go's `OpenSegmented`.
    pub fn open_segmented(dir: &Path, c: &Config) -> Result<Arc<Node>> {
        open_node_format(dir, c, true)
    }

    /// What opening removed: an incomplete final frame, an append that was interrupted and so was not
    /// acknowledged. Go's `Truncated`.
    pub fn truncated(&self) -> Truncation {
        self.read_lock().truncated
    }

    pub(crate) fn routes(&self) -> &crate::segmented_node::ReadRoutes {
        &self.changed.routes
    }

    /// Go's `Close`.
    pub fn close(&self) -> Result<()> {
        let mut n = self.write_lock();
        if n.closed {
            return Ok(());
        }
        n.invalidate_routes();
        n.closed = true;
        n.signal();
        n.closed_size = match n.segments.take() {
            Some(log) => {
                let log = held(log.into_inner());
                let bytes = log.bytes;
                log.close();
                bytes
            }
            None => n.journal().end(),
        };
        n.j = None;
        n.retired = None;
        Ok(())
    }

    /// Routes by key. An optional ID makes retries idempotent within a partition. Go's `Publish`.
    ///
    /// Go refuses a key or an ID that is not valid UTF-8; a `String` cannot hold one.
    pub fn publish(self: &Arc<Self>, ctx: &Context, topic: &str, m: Message) -> Result<Record> {
        let p = self.read_lock().partition(topic, &m.key)?;
        if m.value.as_ref().map_or(0, Vec::len) > MAX_VALUE || m.id.len() > 256 || m.key.len() > 4096 {
            return Err(limit());
        }
        self.schedule_publish(ctx, p, m)
    }

    /// Returns one record. With `wait` it sleeps until the offset exists or the context ends. Go's `Read`.
    pub fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> Result<Record> {
        if offset < 0 {
            return Err(invalid());
        }
        loop {
            ctx.err()?;
            {
                let n = self.read_lock();
                if n.closed {
                    return Err(closed());
                }
                if n.owner(p)? != n.cfg.node {
                    return Err(not_owner());
                }
                let (base, next) = n.stream_bounds(p);
                if offset < base {
                    return Err(expired());
                }
                if offset < next {
                    if let Some(mut log) = n.seg() {
                        return Inner::segment_record(&mut log, p, offset);
                    }
                    let at = n.streams[p].location(offset - base);
                    return read_record(n.journal(), at);
                }
            }
            if !wait {
                return Err(empty());
            }
            self.sleep(ctx, p, offset)?;
        }
    }

    /// The retained record of the partition that was published with exactly this ID, or `None`: no record has
    /// the ID, or retention has removed the one that had it. The index is the one a publish asks for a record
    /// stored before, so nothing is scanned: the lookup reads the record it returns and no other, unless two IDs
    /// share a fingerprint. An empty ID, or one over 256 bytes, is invalid. Go has no such call, and no wire
    /// request asks for it.
    pub fn read_by_id(&self, ctx: &Context, p: &Partition, id: &str) -> Result<Option<Record>> {
        if id.is_empty() || id.len() > 256 {
            return Err(invalid());
        }
        ctx.err()?;
        let n = self.read_lock();
        if n.closed {
            return Err(closed());
        }
        if n.owner(p)? != n.cfg.node {
            return Err(not_owner());
        }
        if let Some(mut log) = n.seg() {
            return Inner::segment_prior(&mut log, p, id);
        }
        match n.streams.get(p) {
            Some(s) => s.stored_id(n.journal(), id),
            None => Ok(None),
        }
    }

    /// Waits until the partition changes or the context ends. It returns at once when the offset already
    /// exists. The caller looks at both again. Go's `sleep`.
    fn sleep(&self, ctx: &Context, p: &Partition, offset: i64) -> Result<()> {
        let seen = {
            let n = self.write_lock();
            n.check_stream(p)?;
            if offset < n.stream_bounds(p).1 {
                return Ok(());
            }
            let count = *held(self.changed.count.lock());
            count
        };
        // A change, the deadline and a cancellation each wake the sleeper; nothing else does. Go selects on the
        // stream's signal and on the context.
        let own = Arc::new(Condvar::new());
        let _sleeping = ctx.wakes(&self.changed, &own);
        let mut count = held(self.changed.count.lock());
        if *count != seen || ctx.err().is_err() {
            return Ok(());
        }
        let key = held(self.changed.sleepers.lock()).put(own.clone());
        while *count == seen && ctx.err().is_ok() {
            count = match ctx.left() {
                None => held(own.wait(count)),
                Some(left) => held(own.wait_timeout(count, left)).0,
            };
            self.changed.woken.fetch_add(1, Ordering::Relaxed);
        }
        // A change has emptied the list already; a sleeper that leaves for another reason takes itself out by
        // its number.
        held(self.changed.sleepers.lock()).take(key);
        Ok(())
    }

    /// How often a caller that slept in a read or in `wait_for` has woken.
    #[cfg(test)]
    fn woken(&self) -> u64 {
        self.changed.woken.load(Ordering::Relaxed)
    }

    /// Test-only observation of readers registered on the node's wait list.
    #[cfg(feature = "test-observe-waiters")]
    pub fn test_waiter_count(&self) -> usize {
        held(self.changed.sleepers.lock()).of.len()
    }

    /// Whether a read of the offset would find the end of the log now: what [`Node::wait_for`] waits on, asked
    /// once and not waited for. A caller that waits for many offsets with one thread asks this after each
    /// change it is told of ([`Node::on_change`]).
    pub fn at_end(&self, p: &Partition, offset: i64) -> Result<bool> {
        if offset < 0 {
            return Err(invalid());
        }
        let n = self.read_lock();
        if n.closed {
            return Err(closed());
        }
        if n.owner(p)? != n.cfg.node {
            return Err(not_owner());
        }
        Ok(offset >= n.stream_bounds(p).1)
    }

    /// Has `tell` called after every change of the node, which is when a sleeper of [`Node::wait_for`] would be
    /// woken, for as long as what is returned lives. `tell` is called by the thread that made the change, with
    /// locks of the node held: it may set a flag or wake a thread, and must not call the node or wait.
    pub fn on_change(&self, tell: Arc<dyn Fn() + Send + Sync>) -> Telling {
        Telling {
            key: held(self.changed.told.lock()).put(Told(tell)),
            changed: self.changed.clone(),
        }
    }

    /// Returns once a read of the offset would no longer find the end of the log: the record exists, or
    /// retention has passed it. It reads nothing. Go's `Await`.
    pub fn wait_for(&self, ctx: &Context, p: &Partition, offset: i64) -> Result<()> {
        if offset < 0 {
            return Err(invalid());
        }
        loop {
            ctx.err()?;
            {
                let n = self.read_lock();
                if n.closed {
                    return Err(closed());
                }
                if n.owner(p)? != n.cfg.node {
                    return Err(not_owner());
                }
                if offset < n.stream_bounds(p).1 {
                    return Ok(());
                }
            }
            self.sleep(ctx, p, offset)?;
        }
    }

    /// Reject an index directory belonging to another open store, including
    /// a different directory with identical first and last records.
    pub fn check_store_dir(&self, dir: &Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let n = self.read_lock();
        if n.closed {
            return Err(closed());
        }
        let actual = n.journal().file().metadata().map_err(from_io)?;
        let other = std::fs::metadata(dir.join("journal.v1")).map_err(from_io)?;
        if actual.dev() != other.dev() || actual.ino() != other.ino() {
            return Err(conflict());
        }
        Ok(())
    }

    /// Retained partition offsets at one instant, with exclusive end. This
    /// observation does not pin files. A later read can still return Expired.
    pub fn retained_range(&self, p: &Partition) -> Result<std::ops::Range<i64>> {
        let n = self.read_lock();
        n.check_stream(p)?;
        let (base, next) = n.stream_bounds(p);
        Ok(base..next)
    }

    /// Go's `Position`.
    pub fn position(&self, ctx: &Context, p: &Partition, g: &str) -> Result<Position> {
        if !valid_name(g) {
            return Err(invalid());
        }
        let n = self.write_lock();
        n.check_stream(p)?;
        let pos = n.group(p, g);
        ctx.err()?;
        Ok(pos)
    }

    /// Advances exactly one offset and replaces this group's state for the partition. Go's `Commit`.
    pub fn commit(&self, ctx: &Context, p: &Partition, g: &str, offset: i64, state: Option<&[u8]>) -> Result<()> {
        self.commit_batch(ctx, p, g, offset, offset.wrapping_add(1), state)
    }

    /// Go's `CommitBatch`.
    pub fn commit_batch(
        &self,
        ctx: &Context,
        p: &Partition,
        g: &str,
        offset: i64,
        next: i64,
        state: Option<&[u8]>,
    ) -> Result<()> {
        if !valid_name(g) || offset < 0 || next <= offset {
            return Err(invalid());
        }
        if state.map_or(0, <[u8]>::len) > MAX_VALUE {
            return Err(limit());
        }
        let mut n = self.write_lock();
        n.check_stream(p)?;
        ctx.err()?;
        if n.group(p, g).next != offset || next > n.stream_bounds(p).1 {
            return Err(conflict());
        }
        let check = Checkpoint {
            expected: (next != offset + 1).then_some(offset),
            topic: p.topic.clone(),
            number: p.number,
            group: g.to_string(),
            next,
            state: slice_of(state.map(<[u8]>::to_vec)),
        };
        if n.segments.is_some() {
            return n.with_log(|n, log| n.segment_commit(log, &check));
        }
        let entry = Entry {
            check: Some(check),
            ..Default::default()
        };
        let ceiling = n.commit_ceiling();
        let at = n.journal_mut().append_within(&entry, ceiling).map_err(from_journal)?;
        n.index(&entry, at)
    }
}

/// Go's `openNodeFormat`.
impl Inner {
    /// The state of a node with the configuration `own` and nothing opened yet.
    pub(crate) fn bare(own: Config) -> Inner {
        Inner {
            segments: None,
            roll_bytes: 0,
            j: None,
            nodes: own.nodes.get().unwrap_or_default().to_vec(),
            topics: own.topics.iter().flatten().cloned().collect(),
            cfg: own,
            streams: BTreeMap::new(),
            closed: false,
            truncated: Truncation::default(),
            max_bytes: 0,
            closed_size: 0,
            retired: None,
            changed: Arc::new(Changed::default()),
        }
    }
}

impl Node {
    /// The node over state that was opened.
    pub(crate) fn over(n: Inner) -> Arc<Node> {
        Arc::new(Node {
            changed: n.changed.clone(),
            inner: RwLock::new(n),
            publishes: PublishQueue::default(),
        })
    }
}

fn open_node_format(dir: &Path, c: &Config, segmented: bool) -> Result<Arc<Node>> {
    validate(c)?;
    let raw = config_json(c)?;
    let own = config_from_json(&raw)?;
    let mut j = open_journal(dir).map_err(from_journal)?;
    let mut n = Inner::bare(own);
    let dir: PathBuf = dir.to_path_buf();
    if !n.open_segments(&j, &dir, &raw, segmented, false)? {
        // Before recovery, which writes: a journal that needs an upgrade is not touched.
        if legacy_only(j.file()).map_err(from_io)? {
            return Err(upgrade_required(&dir));
        }
        recover_legacy(&mut n, &mut j)?;
        n.truncated = j.torn();
    }
    n.j = Some(j);
    Ok(Node::over(n))
}

/// Replays a legacy journal into the index, then writes the manifest if the configuration has more topics than
/// the journal declares, and the fence if the journal has none.
fn recover_legacy(n: &mut Inner, j: &mut Journal) -> Result<()> {
    struct Replay<'a> {
        n: &'a mut Inner,
        declared: usize,
        /// The error a callback refused a frame with: recovery reports its text, and this keeps its kinds.
        refused: Option<Error>,
    }
    let replay = std::cell::RefCell::new(Replay {
        n,
        declared: 0,
        refused: None,
    });
    let refuse = |e: Error| {
        let text = e.message().to_string();
        replay.borrow_mut().refused = Some(e);
        text
    };
    let recovered = j.recover(
        Some(&mut |scanned, at| {
            if replay.borrow().declared == 0 {
                return Err(refuse(Error::other("missing manifest")));
            }
            let p = Partition::new(scanned.topic, scanned.number);
            let indexed = replay.borrow_mut().n.index_record(&p, scanned.offset, scanned.id, at);
            indexed.map_err(refuse)
        }),
        &mut |entry, at| {
            if let Some(saved) = &entry.config {
                let mut r = replay.borrow_mut();
                if saved.node != r.n.cfg.node || saved.nodes.get().unwrap_or_default() != r.n.nodes {
                    drop(r);
                    return Err(refuse(Error::other("data directory node layout mismatch")));
                }
                // Go names whichever topic its map gives first; here it is the first by name.
                let mut topics: Vec<_> = saved.topics.iter().flatten().collect();
                topics.sort();
                for (topic, count) in &topics {
                    if r.n.topics.get(topic).copied().unwrap_or(0) != *count {
                        drop(r);
                        return Err(refuse(Error::other(format!("topic {topic} removed or resized"))));
                    }
                }
                r.declared = topics.len();
                return Ok(());
            }
            if replay.borrow().declared == 0 {
                return Err(refuse(Error::other("missing manifest")));
            }
            let indexed = replay.borrow_mut().n.index(&entry, at);
            indexed.map_err(refuse)
        },
    );
    let Replay { n, declared, refused } = replay.into_inner();
    match recovered {
        Ok(()) => {}
        Err(e @ JournalError::Replay { .. }) => {
            let mut out = Error::other(e.to_string());
            for kind in Kind::ALL {
                if refused.as_ref().is_some_and(|r| r.is(kind)) {
                    out = out.also(kind);
                }
            }
            return Err(out);
        }
        Err(e) => return Err(from_journal(e)),
    }
    if declared != n.topics.len() {
        let manifest = Entry {
            config: Some(n.cfg.clone()),
            ..Default::default()
        };
        j.append(&manifest).map_err(from_journal)?;
    }
    if !j.fenced() {
        // A 0.2.x journal: mark it so a 0.2.x binary refuses the directory from now on.
        let fence = Entry {
            fence: 1,
            ..Default::default()
        };
        j.append(&fence).map_err(from_journal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant as Clock;

    /// Makes a directory that was not there, so that what is removed at the end is this test's own.
    fn own_scratch(stem: &str) -> PathBuf {
        for number in 0.. {
            let dir = std::env::temp_dir().join(format!("dostoevsky-waits-{stem}-{}-{number}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", dir.display()),
            }
        }
        unreachable!()
    }

    fn open(stem: &str) -> (Arc<Node>, PathBuf) {
        let mut nodes = Slice::default();
        nodes.set(vec!["a".to_string()]);
        let c = Config {
            node: "a".into(),
            nodes,
            topics: Some(vec![("jobs".to_string(), 1)]),
        };
        let dir = own_scratch(stem);
        (Node::open(&dir, &c).unwrap(), dir)
    }

    fn message(value: &str, id: &str) -> Message {
        Message {
            key: String::new(),
            value: Some(value.as_bytes().to_vec()),
            id: id.to_string(),
        }
    }

    /// The records this thread has read by their place: journal entries and located segment records.
    fn record_reads() -> u64 {
        crate::journal::READS.with(std::cell::Cell::get) + crate::seglayer::RECORD_READS.with(std::cell::Cell::get)
    }

    /// Asks for every ID of the first forty records. One below the floor is gone and costs no read; any other is
    /// the record a read of its offset gives, for one read.
    fn look_up_all(node: &Node, floor: i64, name: &str) {
        let ctx = Context::background();
        let p = Partition::new("jobs", 0);
        for i in (0..40i64).filter(|i| i % 5 != 4) {
            let before = record_reads();
            let got = node.read_by_id(&ctx, &p, &format!("id{i}")).unwrap();
            let reads = record_reads() - before;
            if i < floor {
                assert_eq!(got, None, "{name}: id{i} is below the floor {floor}");
                assert_eq!(reads, 0, "{name}: id{i}, which is gone");
            } else {
                assert_eq!(reads, 1, "{name}: id{i}");
                assert_eq!(got, Some(node.read(&ctx, &p, i, false).unwrap()), "{name}: id{i}");
            }
        }
        let before = record_reads();
        assert_eq!(node.read_by_id(&ctx, &p, "id-nobody-used").unwrap(), None, "{name}");
        assert_eq!(
            node.read_by_id(&ctx, &p, "id4").unwrap(),
            None,
            "{name}: offset 4 has no ID"
        );
        assert_eq!(record_reads(), before, "{name}: an unknown ID");
    }

    /// A lookup by ID gives the record a read of its offset gives and reads no other record; an unknown ID and
    /// one whose record retention removed give nothing and read nothing; a store opened again answers the same.
    #[test]
    fn a_lookup_by_id_reads_the_record_it_returns_and_no_other() {
        crate::testing::limit();
        let _turn = crate::seam::test_turn();
        for segmented in [false, true] {
            let name = if segmented { "segmented" } else { "legacy" };
            let dir = own_scratch(&format!("by-id-{name}"));
            let mut nodes = Slice::default();
            nodes.set(vec!["a".to_string()]);
            let c = Config {
                node: "a".into(),
                nodes,
                topics: Some(vec![("jobs".to_string(), 1)]),
            };
            let open = || {
                if segmented {
                    Node::open_segmented(&dir, &c).unwrap()
                } else {
                    Node::open(&dir, &c).unwrap()
                }
            };
            let ctx = Context::background();
            let p = Partition::new("jobs", 0);

            let node = open();
            assert_eq!(
                node.read_by_id(&ctx, &p, "id0").unwrap(),
                None,
                "{name}: an empty partition"
            );
            for i in 0..40 {
                // Every fifth record has no ID.
                let id = if i % 5 == 4 { String::new() } else { format!("id{i}") };
                node.publish(&ctx, "jobs", message(&format!("v{i}"), &id)).unwrap();
            }
            look_up_all(&node, 0, name);
            node.close().unwrap();
            drop(node);

            let node = open();
            look_up_all(&node, 0, name);
            let floors: BTreeMap<Partition, i64> = [(p.clone(), 10)].into();
            node.retain(&ctx, &floors).unwrap();
            look_up_all(&node, 10, name);
            // An ID that left with its record is free: its next publish is a new record, and the lookup finds it.
            let again = node.publish(&ctx, "jobs", message("again", "id3")).unwrap();
            assert_eq!(again.offset, 40, "{name}");
            let late = node.publish(&ctx, "jobs", message("late", "late")).unwrap();
            for record in [&again, &late] {
                let before = record_reads();
                let got = node.read_by_id(&ctx, &p, &record.id).unwrap();
                assert_eq!(record_reads() - before, 1, "{name}: {}", record.id);
                assert_eq!(got, Some(node.read(&ctx, &p, record.offset, false).unwrap()), "{name}");
                assert_eq!(got.unwrap().id, record.id, "{name}");
            }
            node.close().unwrap();
            drop(node);

            let node = open();
            for record in [&again, &late] {
                let got = node.read_by_id(&ctx, &p, &record.id).unwrap();
                assert_eq!(got, Some(node.read(&ctx, &p, record.offset, false).unwrap()), "{name}");
            }
            for i in (10..40i64).filter(|i| i % 5 != 4) {
                let got = node.read_by_id(&ctx, &p, &format!("id{i}")).unwrap();
                assert_eq!(
                    got,
                    Some(node.read(&ctx, &p, i, false).unwrap()),
                    "{name}: id{i}, opened again"
                );
            }
            assert_eq!(
                node.read_by_id(&ctx, &p, "id7").unwrap(),
                None,
                "{name}: gone, opened again"
            );

            // What is refused: no ID, one too long, a partition this node does not have, a closed node.
            assert!(node.read_by_id(&ctx, &p, "").unwrap_err().is(Kind::Invalid), "{name}");
            assert!(
                node.read_by_id(&ctx, &p, &"i".repeat(257))
                    .unwrap_err()
                    .is(Kind::Invalid),
                "{name}"
            );
            assert_eq!(node.read_by_id(&ctx, &p, &"i".repeat(256)).unwrap(), None, "{name}");
            assert!(
                node.read_by_id(&ctx, &Partition::new("jobs", 1), "id12").is_err(),
                "{name}"
            );
            node.close().unwrap();
            assert!(
                node.read_by_id(&ctx, &p, "id12").unwrap_err().is(Kind::Closed),
                "{name}"
            );
            drop(node);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// What one who waits for many offsets with one thread is given: whether an offset is at the end of the log,
    /// asked and not waited for, with the refusals of `wait_for`; and a call at every change, until what
    /// `on_change` gave is dropped.
    #[test]
    fn the_end_of_the_log_is_asked_and_a_change_is_told() {
        crate::testing::limit();
        let (node, dir) = open("at-end");
        let ctx = Context::background();
        let p = Partition::new("jobs", 0);
        assert!(node.at_end(&p, 0).unwrap());
        assert!(node.at_end(&p, -1).unwrap_err().is(Kind::Invalid));
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let telling = {
            let told = told.clone();
            node.on_change(Arc::new(move || {
                told.fetch_add(1, Ordering::SeqCst);
            }))
        };
        node.publish(&ctx, "jobs", message("one", "")).unwrap();
        let after_one = told.load(Ordering::SeqCst);
        assert!(after_one >= 1);
        assert!(!node.at_end(&p, 0).unwrap() && node.at_end(&p, 1).unwrap());
        // It agrees with the wait: what is not at the end is not waited for.
        node.wait_for(&ctx, &p, 0).unwrap();
        drop(telling);
        node.publish(&ctx, "jobs", message("two", "")).unwrap();
        assert_eq!(told.load(Ordering::SeqCst), after_one);
        assert!(!node.at_end(&p, 1).unwrap());
        node.close().unwrap();
        assert!(node.at_end(&p, 5).unwrap_err().is(Kind::Closed));
        drop(node);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Readers that wait with a context that can be cancelled sleep until something happens: they are not woken
    /// to look at the context. Sixty-four of them, for a third of a second, wake only when they are cancelled.
    #[test]
    fn a_waiting_read_sleeps_until_a_change_the_deadline_or_a_cancellation() {
        crate::testing::limit();
        let (node, dir) = open("idle");
        let p = Partition::new("jobs", 0);
        let (ctx, cancel) = Context::with_cancel();
        let waiting: Vec<_> = (0..64)
            .map(|i| {
                let (node, p) = (node.clone(), p.clone());
                // Half of them have a deadline as well, far away, as a read of the server has.
                let ctx = if i % 2 == 0 {
                    ctx.clone()
                } else {
                    ctx.until(Clock::now() + Duration::from_secs(600))
                };
                std::thread::spawn(move || {
                    if i % 4 < 2 {
                        node.wait_for(&ctx, &p, 0).unwrap_err()
                    } else {
                        node.read(&ctx, &p, 0, true).unwrap_err()
                    }
                })
            })
            .collect();
        let begun = Clock::now();
        while held(ctx.cancelled.as_ref().unwrap().sleepers.lock()).len() < 64 {
            assert!(
                begun.elapsed() < Duration::from_secs(20),
                "the readers did not come to sleep"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(300));
        // The system may wake a sleeper for no reason, rarely. Looking every 2 ms would be 9,600 wakes here.
        assert!(
            node.woken() < 8,
            "sleepers woke with nothing to wake them: {}",
            node.woken()
        );

        let cancelled_at = Clock::now();
        cancel.cancel();
        for reader in waiting {
            assert_eq!(reader.join().unwrap().message(), "context canceled");
        }
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(5),
            "{:?}",
            cancelled_at.elapsed()
        );
        // Each woke once; one whose cancellation came between its look and its sleep did not sleep at all.
        assert!(node.woken() < 64 + 8, "{}", node.woken());
        assert!(held(ctx.cancelled.as_ref().unwrap().sleepers.lock()).is_empty());
        node.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What one connection's end costs the others: nothing. Of 32 sleepers with a context each, a cancellation
    /// wakes its own and no other, and none of the others ends. The server measures the same with real
    /// connections (`server_load.py`).
    #[test]
    fn a_cancellation_wakes_its_own_sleeper_and_no_other() {
        crate::testing::limit();
        let (node, dir) = open("others");
        let p = Partition::new("jobs", 0);
        let contexts: Vec<_> = (0..32).map(|_| Context::with_cancel()).collect();
        let asleep = |ctx: &Context| held(ctx.cancelled.as_ref().unwrap().sleepers.lock()).len();
        let waiting: Vec<_> = contexts
            .iter()
            .map(|(ctx, _)| {
                let (node, p, ctx) = (node.clone(), p.clone(), ctx.clone());
                std::thread::spawn(move || node.wait_for(&ctx, &p, 0).unwrap_err())
            })
            .collect();
        let begun = Clock::now();
        while contexts.iter().any(|(ctx, _)| asleep(ctx) == 0) {
            assert!(
                begun.elapsed() < Duration::from_secs(20),
                "the readers did not come to sleep"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = node.woken();
        contexts[0].1.cancel();
        let mut waiting = waiting.into_iter();
        assert_eq!(waiting.next().unwrap().join().unwrap().message(), "context canceled");
        std::thread::sleep(Duration::from_millis(200));
        // The one that ended woke once, or not at all if its cancellation came between its look and its sleep.
        // The 31 others did not wake; the system may wake a sleeper for no reason, rarely, and with the old
        // shared condition this was 32.
        let woke = node.woken() - before;
        assert!(woke < 8, "{woke}");
        let rest: Vec<_> = waiting.collect();
        assert!(rest.iter().all(|w| !w.is_finished()));
        assert!(contexts[1..].iter().all(|(ctx, _)| asleep(ctx) == 1));

        for (_, cancel) in &contexts[1..] {
            cancel.cancel();
        }
        for reader in rest {
            assert_eq!(reader.join().unwrap().message(), "context canceled");
        }
        node.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A context made below another ends with it and by its own handle, and leaves the one above alone.
    #[test]
    fn a_context_below_another_ends_with_it_and_alone() {
        crate::testing::limit();
        let (node, dir) = open("below");
        let p = Partition::new("jobs", 0);
        let (above, end_above) = Context::with_cancel();
        let (first, end_first) = above.child();
        let (second, _end_second) = above.child();
        end_first.cancel();
        assert_eq!(first.err().unwrap_err().message(), "context canceled");
        assert!(second.err().is_ok() && above.err().is_ok());

        // A sleeper on the one below wakes when the one above ends.
        let asleep = |ctx: &Context| held(ctx.cancelled.as_ref().unwrap().sleepers.lock()).len();
        let reader = {
            let (node, p, ctx) = (node.clone(), p.clone(), second.clone());
            std::thread::spawn(move || node.wait_for(&ctx, &p, 0).unwrap_err())
        };
        let begun = Clock::now();
        while asleep(&second) == 0 {
            assert!(
                begun.elapsed() < Duration::from_secs(20),
                "the reader did not come to sleep"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        end_above.cancel();
        assert_eq!(reader.join().unwrap().message(), "context canceled");

        // One made after the end has ended, a deadline is kept, and those out of use are not kept.
        assert!(above.child().0.err().is_err());
        let timed = Context::with_timeout(Duration::from_secs(60));
        assert_eq!(timed.child().0.deadline(), timed.deadline());
        let (parent, _end_parent) = Context::with_cancel();
        for _ in 0..100 {
            let _ = parent.child();
        }
        let (_kept, _end_kept) = parent.child();
        assert_eq!(held(parent.cancelled.as_ref().unwrap().children.lock()).len(), 1);
        node.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A deadline ends a wait at its time, and a record ends it at once, with a context that can be cancelled.
    #[test]
    fn a_deadline_and_a_record_still_end_a_wait() {
        crate::testing::limit();
        let (node, dir) = open("ends");
        let p = Partition::new("jobs", 0);
        let (ctx, _cancel) = Context::with_cancel();
        let begun = Clock::now();
        let timed = node
            .read(&ctx.until(begun + Duration::from_millis(200)), &p, 0, true)
            .unwrap_err();
        assert_eq!(timed.message(), "context deadline exceeded");
        assert!(begun.elapsed() >= Duration::from_millis(200) && begun.elapsed() < Duration::from_secs(5));

        let reading = {
            let (node, p, ctx) = (node.clone(), p.clone(), ctx.clone());
            std::thread::spawn(move || node.read(&ctx, &p, 0, true))
        };
        while held(ctx.cancelled.as_ref().unwrap().sleepers.lock()).is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let m = Message {
            key: String::new(),
            value: Some(b"v".to_vec()),
            id: String::new(),
        };
        node.publish(&Context::background(), "jobs", m).unwrap();
        assert_eq!(reading.join().unwrap().unwrap().offset, 0);
        node.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
