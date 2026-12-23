//! Immutable versions stored in a single segmented topic. The node owns fsync, locking, and producer-ID deduplication.
use dostoevsky_core::errors::{Error, Kind, Result};
use dostoevsky_core::node::{Config, Context, Message, Node, Partition, Record, MAX_VALUE};
use dostoevsky_format::{gobind::Slice, sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path, sync::Arc};

pub mod catalog;
pub mod document;
pub mod handles;
pub mod index;
pub mod provenance;
pub mod reconcile;
pub mod state;
#[cfg(all(feature = "experimental-v42", feature = "native-live"))]
pub mod vault18;

const TOPIC: &str = "memory";
const MAX_FILE_BYTES: usize = 1_000_000;
pub const MAX_ORDER: u64 = (1 << 53) - 1;

pub fn open(directory: &Path) -> Result<Arc<Node>> {
    let mut nodes = Slice::default();
    nodes.set(vec!["local".to_owned()]);
    Node::open_segmented(
        directory,
        &Config {
            node: "local".into(),
            nodes,
            topics: Some(vec![(TOPIC.into(), 1)]),
        },
    )
}

/// Open a store for a read command. A directory without the core journal is uninitialized.
pub fn open_existing(directory: &Path) -> Result<Option<Arc<Node>>> {
    let journal = dostoevsky_core::journal::join(directory, "journal.v1");
    match std::fs::metadata(&journal) {
        Ok(marker) if marker.is_file() => open(directory).map(Some),
        Ok(_) => Ok(None),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(Error::other(format!("{}: {e}", journal.display()))),
    }
}

fn invalid(message: &str) -> Error {
    Error::new(Kind::Invalid, message)
}

pub fn valid_component(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

// The final two components are revision and digest. The preceding key is opaque.
fn parts(id: &str) -> Option<(&str, &str)> {
    let (revision, digest) = id.rsplit_once('/')?;
    let (key, revision_name) = revision.rsplit_once('/')?;
    if !valid_key(key)
        || !valid_component(revision_name)
        || digest.len() != 64
        || !digest.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    Some((key, digest))
}

// A normalized UTF-8 repo path, a NUL separator, then the unmodified file bytes.
fn valid_repo_path(path: &str) -> bool {
    !path.contains(['\0', '\\'])
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

pub fn stored_content(value: &[u8]) -> Option<(&str, &[u8])> {
    let end = value.iter().position(|&b| b == 0)?;
    let path = std::str::from_utf8(&value[..end]).ok()?;
    valid_repo_path(path).then_some((path, &value[end + 1..]))
}

pub fn put(node: &Arc<Node>, id: &str, digest: &str, path: &Path, order: u64, repo_path: &str) -> Result<()> {
    PreparedPut::new(id, digest, path, order, repo_path)?.publish(node)
}

/// A validated revision whose file contents are ready to publish.
pub struct PreparedPut(
    Message,
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))] Option<(u64, [u8; 32], [u8; 32])>,
);

enum PreparationError {
    Invalid(Error),
    Unreadable(String),
    Oversize(u64),
    DigestMismatch,
}

impl PreparationError {
    fn into_error(self) -> Error {
        match self {
            Self::Invalid(error) => error,
            Self::Unreadable(message) => invalid(&message),
            Self::Oversize(_) => invalid("file exceeds 1000000 bytes"),
            Self::DigestMismatch => invalid("file digest mismatch"),
        }
    }
}

fn validate_put<'a>(id: &'a str, digest: &str, order: u64, repo_path: &str) -> Result<&'a str> {
    if !(1..=MAX_ORDER).contains(&order) {
        return Err(invalid("order outside 1..=9007199254740991"));
    }
    let (key, suffix) = parts(id).ok_or_else(|| invalid("invalid memory id"))?;
    if suffix != digest {
        return Err(invalid("digest differs from the id suffix"));
    }
    if !valid_repo_path(repo_path) {
        return Err(invalid("expected a normalized repository-relative path"));
    }
    if format!("{id}/{order}").len() > 256 {
        return Err(invalid("producer id exceeds 256 bytes"));
    }
    Ok(key)
}

impl PreparedPut {
    pub fn new(id: &str, digest: &str, path: &Path, order: u64, repo_path: &str) -> Result<Self> {
        Self::prepare(id, digest, path, order, repo_path).map_err(PreparationError::into_error)
    }

    /// A revision whose contents are already in memory.
    /// Derive the content-addressed identity from the same immutable bytes used
    /// for publication. No caller-supplied digest can bypass validation.
    #[cfg(feature = "experimental-v42")]
    pub fn from_content(key: &str, bytes: &[u8], order: u64, path: &str) -> Result<Self> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(invalid("file exceeds 1000000 bytes"));
        }
        let digest = sha256::hex(&sha256::digest(bytes));
        let id = format!("{key}/r/{digest}");
        let checked = validate_put(&id, &digest, order, path)?;
        Self::assemble(checked, &id, bytes, order, path).map_err(PreparationError::into_error)
    }

    pub fn from_bytes(id: &str, digest: &str, bytes: &[u8], order: u64, repo_path: &str) -> Result<Self> {
        let key = validate_put(id, digest, order, repo_path)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(invalid("file exceeds 1000000 bytes"));
        }
        Self::message(key, id, digest, bytes, order, repo_path).map_err(PreparationError::into_error)
    }

    fn prepare(
        id: &str,
        digest: &str,
        path: &Path,
        order: u64,
        repo_path: &str,
    ) -> std::result::Result<Self, PreparationError> {
        let key = validate_put(id, digest, order, repo_path).map_err(PreparationError::Invalid)?;
        let file_error = |error: std::io::Error| PreparationError::Unreadable(format!("{}: {error}", path.display()));
        let file = File::open(path).map_err(file_error)?;
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(file_error)?;
        if bytes.len() > MAX_FILE_BYTES {
            let size = file.metadata().map_err(file_error)?.len().max(bytes.len() as u64);
            return Err(PreparationError::Oversize(size));
        }
        Self::message(key, id, digest, &bytes, order, repo_path)
    }

    fn message(
        key: &str,
        id: &str,
        digest: &str,
        bytes: &[u8],
        order: u64,
        repo_path: &str,
    ) -> std::result::Result<Self, PreparationError> {
        if repo_path.len() >= MAX_VALUE - bytes.len() {
            return Err(PreparationError::Invalid(invalid(
                "repository path exceeds the remaining node value capacity",
            )));
        }
        if sha256::hex(&sha256::digest(bytes)) != digest {
            return Err(PreparationError::DigestMismatch);
        }
        Self::assemble(key, id, bytes, order, repo_path)
    }

    fn assemble(
        key: &str,
        id: &str,
        bytes: &[u8],
        order: u64,
        repo_path: &str,
    ) -> std::result::Result<Self, PreparationError> {
        if repo_path.len() >= MAX_VALUE - bytes.len() {
            return Err(PreparationError::Invalid(invalid(
                "repository path exceeds the remaining node value capacity",
            )));
        }
        let mut value = Vec::with_capacity(repo_path.len() + 1 + bytes.len());
        value.extend_from_slice(repo_path.as_bytes());
        value.push(0);
        value.extend_from_slice(bytes);
        let message = Message {
            key: key.to_owned(),
            id: format!("{id}/{order}"),
            value: Some(value),
        };
        Ok(Self(
            message,
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            None,
        ))
    }

    pub fn publish(self, node: &Arc<Node>) -> Result<()> {
        let producer_id = self.0.id.clone();
        node.publish(&Context::background(), TOPIC, self.0).map_err(|e| {
            // The ID includes the content hash, so only a different repository path can conflict.
            if e.is(Kind::Conflict) {
                e.with_message(format!("{producer_id} stored with another repository path"))
            } else {
                e
            }
        })?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub id: String,
    pub order: u64,
    pub sha256: String,
}

fn producer_parts(producer: &str) -> Option<(&str, &str, &str, u64)> {
    let (id, suffix) = producer.rsplit_once('/')?;
    let (key, hash) = parts(id)?;
    let order: u64 = suffix.parse().ok()?;
    ((1..=MAX_ORDER).contains(&order) && order.to_string() == suffix).then_some((id, key, hash, order))
}

pub fn valid_key(key: &str) -> bool {
    key.split('/').count() == 3 && key.split('/').all(valid_component)
}

pub fn valid_producer_id(producer: &str) -> bool {
    producer.len() <= 256 && producer_parts(producer).is_some()
}

pub fn valid_key_prefix(prefix: &str) -> bool {
    let mut parts = prefix.strip_suffix('/').unwrap_or(prefix).split('/');
    prefix.is_empty() || (parts.clone().count() <= 3 && parts.all(valid_component))
}

pub fn matches_prefix(value: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || value == prefix
        || value
            .strip_prefix(prefix.trim_end_matches('/'))
            .is_some_and(|s| s.starts_with('/'))
}

fn corrupt(record: &Record) -> Error {
    Error::new(Kind::CorruptLog, format!("invalid memory record at {}", record.offset))
}

fn checked_content<'a>(record: &'a Record, hash: &str) -> Result<(&'a str, &'a [u8])> {
    let content = record
        .value
        .get()
        .and_then(stored_content)
        .ok_or_else(|| corrupt(record))?;
    if sha256::hex(&sha256::digest(content.1)) != hash {
        return Err(corrupt(record));
    }
    Ok(content)
}

/// The path and bytes of one stored revision, through the core's producer-ID index: no scan.
pub fn get(node: &Node, producer: &str) -> Result<Option<(String, Vec<u8>)>> {
    let (_, key, hash, _) = producer_parts(producer).ok_or_else(|| invalid("expected ID/ORDER"))?;
    let partition = Partition::new(TOPIC, 0);
    let Some(record) = node.read_by_id(&Context::background(), &partition, producer)? else {
        return Ok(None);
    };
    // The same checks as a scan makes of every record it reads.
    if record.id != producer || record.key != key {
        return Err(corrupt(&record));
    }
    let (path, bytes) = checked_content(&record, hash)?;
    Ok(Some((path.into(), bytes.into())))
}

fn visit(
    node: &Node,
    prefix: &str,
    limit: Option<u64>,
    mut add: impl FnMut(&Record, Version, &str, &[u8]),
) -> Result<()> {
    let partition = Partition::new(TOPIC, 0);
    let context = Context::background();
    for offset in 0.. {
        if Some(offset as u64) == limit {
            break;
        }
        let record = match node.read(&context, &partition, offset, false) {
            Ok(record) => record,
            Err(e) if e.is(Kind::Empty) => break,
            Err(e) => return Err(e),
        };
        let (id, key, hash, order) = producer_parts(&record.id).ok_or_else(|| corrupt(&record))?;
        if record.key != key {
            return Err(corrupt(&record));
        }
        if matches_prefix(id, prefix) {
            let (path, bytes) = checked_content(&record, hash)?;
            add(
                &record,
                Version {
                    id: id.into(),
                    order,
                    sha256: hash.into(),
                },
                path,
                bytes,
            );
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Snapshot {
    pub(crate) count: u64,
    pub(crate) chain: [u8; 32],
}

impl Snapshot {
    pub(crate) fn apply(&mut self, offset: u64, key: &str, producer: &str, value: &[u8]) {
        let mut hash = sha256::Hasher::new();
        hash.write(&self.chain);
        hash.write(&offset.to_be_bytes());
        for field in [key.as_bytes(), producer.as_bytes(), value] {
            hash.write(&(field.len() as u32).to_be_bytes());
            hash.write(field);
        }
        self.chain = hash.sum();
        self.count += 1;
    }

    fn token(&self) -> String {
        format!("{}:{}", self.count, sha256::hex(&self.chain))
    }
}

/// A requested catalog version. Parse before opening the store.
pub struct SnapshotPin<'a> {
    pub(crate) count: u64,
    pub(crate) hash: &'a str,
}

impl<'a> SnapshotPin<'a> {
    pub fn parse(token: &'a str) -> Result<Self> {
        let bad = || invalid("expected a canonical snapshot token N:H");
        let (n, hash) = token.split_once(':').ok_or_else(bad)?;
        let count: u64 = n.parse().map_err(|_| bad())?;
        if count.to_string() != n
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad());
        }
        Ok(Self { count, hash })
    }
}

/// Build a catalog view from verified records in a single pass. Use the view only on success.
pub fn visit_snapshot(
    node: &Node,
    pin: Option<&SnapshotPin<'_>>,
    mut add: impl FnMut(&Record, Version, &str, &[u8]),
) -> Result<String> {
    let mut snapshot = Snapshot::default();
    visit(node, "", pin.map(|p| p.count), |record, version, path, bytes| {
        snapshot.apply(
            record.offset as u64,
            &record.key,
            &record.id,
            record.value.get().unwrap(),
        );
        add(record, version, path, bytes);
    })?;
    if let Some(pin) = pin {
        if pin.count != snapshot.count {
            return Err(Error::other("snapshot not reached"));
        }
        if pin.hash != sha256::hex(&snapshot.chain) {
            return Err(invalid("snapshot hash differs from this store"));
        }
    }
    Ok(snapshot.token())
}

/// Current revisions at a verified snapshot, grouped by stream key.
/// Equal source orders have no winner. Candidates are sorted by revision ID.
#[derive(Debug)]
pub struct CatalogView<T> {
    pub snapshot: String,
    pub streams: BTreeMap<String, Vec<(Version, T)>>,
}

/// Scan the requested prefix once. The projection selects the metadata to retain
/// from each candidate's path and bytes. The completed view is returned only
/// after the entire prefix and its token have been verified.
pub fn catalog_view<T>(
    node: &Node,
    pin: Option<&SnapshotPin<'_>>,
    project: impl Fn(&str, &[u8]) -> T,
) -> Result<CatalogView<T>> {
    catalog_view_at_offset(node, pin, |_, path, bytes| project(path, bytes))
}

fn catalog_view_at_offset<T>(
    node: &Node,
    pin: Option<&SnapshotPin<'_>>,
    project: impl Fn(i64, &str, &[u8]) -> T,
) -> Result<CatalogView<T>> {
    let mut streams = BTreeMap::<String, Vec<(Version, T)>>::new();
    let snapshot = visit_snapshot(node, pin, |record, version, path, bytes| {
        let candidates = streams.entry(record.key.clone()).or_default();
        if let Some((current, _)) = candidates.first() {
            match version.order.cmp(&current.order) {
                std::cmp::Ordering::Less => return,
                std::cmp::Ordering::Greater => candidates.clear(),
                std::cmp::Ordering::Equal => {}
            }
        }
        candidates.push((version, project(record.offset, path, bytes)));
    })?;
    for candidates in streams.values_mut() {
        candidates.sort_unstable_by(|a, b| a.0.id.cmp(&b.0.id));
    }
    Ok(CatalogView { snapshot, streams })
}

fn scan_snapshot(node: &Node, mut add: impl FnMut(&str, &str)) -> Result<String> {
    visit_snapshot(node, None, |record, _, path, _| add(&record.id, path))
}

pub fn snapshot(node: &Node) -> Result<String> {
    scan_snapshot(node, |_, _| {})
}

pub fn ids(node: &Node, prefix: &str) -> Result<Vec<Version>> {
    let mut versions = Vec::new();
    visit(node, prefix, None, |_, version, _, _| versions.push(version))?;
    versions.sort_unstable();
    Ok(versions)
}

pub struct Revision {
    pub version: Version,
    pub repo_path: String,
}

pub fn streams(node: &Node) -> Result<BTreeMap<String, Vec<Revision>>> {
    let mut streams = BTreeMap::<String, Vec<Revision>>::new();
    visit(node, "", None, |record, version, path, _| {
        streams.entry(record.key.clone()).or_default().push(Revision {
            version,
            repo_path: path.into(),
        });
    })?;
    for rows in streams.values_mut() {
        rows.sort_unstable_by(|a, b| (a.version.order, &a.version.id).cmp(&(b.version.order, &b.version.id)));
    }
    Ok(streams)
}

/// A source-order tie leaves every candidate visible until a later put resolves it.
#[derive(Debug, PartialEq, Eq)]
pub enum Current<'a> {
    Missing,
    One(&'a Version),
    Ambiguous(Vec<&'a Version>),
}

pub fn current<'a>(versions: &'a [Version], key: &str) -> Current<'a> {
    let matches = || versions.iter().filter(|v| parts(&v.id).is_some_and(|(k, _)| k == key));
    let Some(highest) = matches().map(|v| v.order).max() else {
        return Current::Missing;
    };
    let tied: Vec<_> = matches().filter(|v| v.order == highest).collect();
    if tied.len() == 1 {
        Current::One(tied[0])
    } else {
        Current::Ambiguous(tied)
    }
}

#[cfg(feature = "experimental-v42")]
impl PreparedPut {
    /// Predict a fresh, contiguous cut. Callers must compare it with actual
    /// admitted offsets before trusting a projection.
    pub fn fresh_cut(items: &[Self], count: u64, chain: [u8; 32]) -> Result<[u8; 32]> {
        count
            .checked_add(items.len() as u64)
            .ok_or_else(|| invalid("cut overflow"))?;
        let mut s = Snapshot { count, chain };
        for item in items {
            let msg = &item.0;
            s.apply(
                s.count,
                &msg.key,
                &msg.id,
                msg.value.as_deref().ok_or_else(|| invalid("empty document"))?,
            );
        }
        Ok(s.chain)
    }
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
impl PreparedPut {
    /// Fresh, unique lab admissions only. A transition stays attached to the
    /// immutable validated input it was calculated from until it is consumed.
    pub fn bind429(items: &mut [Self], count: u64, chain: [u8; 32]) -> Result<[u8; 32]> {
        count
            .checked_add(items.len() as u64)
            .ok_or_else(|| invalid("cut overflow"))?;
        let mut s = Snapshot { count, chain };
        for item in items {
            let prev = s.chain;
            let at = s.count;
            let m = &item.0;
            s.apply(
                at,
                &m.key,
                &m.id,
                m.value.as_deref().ok_or_else(|| invalid("empty record"))?,
            );
            item.1 = Some((at, prev, s.chain));
        }
        Ok(s.chain)
    }
}

#[cfg(feature = "lab-heap")]
pub mod heap4213;
