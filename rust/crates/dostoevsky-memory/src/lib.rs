//! Immutable versions stored in a single segmented topic. The node owns fsync, locking, and producer-ID deduplication.
use dostoevsky_core::errors::{Error, Kind, Result};
use dostoevsky_core::node::{Config, Context, Message, Node, Partition, MAX_VALUE};
use dostoevsky_format::{gobind::Slice, sha256};
use std::{fs::File, io::Read, path::Path, sync::Arc};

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

fn invalid(message: &str) -> Error {
    Error::new(Kind::Invalid, message)
}

// The final two components are revision and digest. The preceding key is opaque.
fn parts(id: &str) -> Option<(&str, &str)> {
    let (revision, digest) = id.rsplit_once('/')?;
    let (key, _) = revision.rsplit_once('/')?;
    let valid_part = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if key.split('/').count() != 3
        || !revision.split('/').all(valid_part)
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
    let file_error = |error: std::io::Error| Error::new(Kind::Invalid, format!("{}: {error}", path.display()));
    let file = File::open(path).map_err(file_error)?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(invalid("file exceeds 1000000 bytes"));
    }
    if repo_path.len() >= MAX_VALUE - bytes.len() {
        return Err(invalid("repository path exceeds the remaining node value capacity"));
    }
    if sha256::hex(&sha256::digest(&bytes)) != digest {
        return Err(invalid("file digest mismatch"));
    }
    let mut value = Vec::with_capacity(repo_path.len() + 1 + bytes.len());
    value.extend_from_slice(repo_path.as_bytes());
    value.push(0);
    value.extend_from_slice(&bytes);
    let message = Message {
        key: key.to_owned(),
        id: format!("{id}/{order}"),
        value: Some(value),
    };
    node.publish(&Context::background(), TOPIC, message).map_err(|e| {
        if e.is(Kind::Conflict) {
            e.with_message(format!("conflicting record {id}/{order}"))
        } else {
            e
        }
    })?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub id: String,
    pub order: u64,
    pub sha256: String,
}

fn visit(node: &Node, prefix: &str, mut accept: impl FnMut(Version, &[u8])) -> Result<()> {
    let partition = Partition::new(TOPIC, 0);
    let context = Context::background();
    for offset in 0.. {
        let record = match node.read(&context, &partition, offset, false) {
            Ok(record) => record,
            Err(e) if e.is(Kind::Empty) => break,
            Err(e) => return Err(e),
        };
        let corrupt = || Error::new(Kind::CorruptLog, format!("invalid memory record at {offset}"));
        let (id, order) = record.id.rsplit_once('/').ok_or_else(corrupt)?;
        let (key, hash) = parts(id).ok_or_else(corrupt)?;
        let number: u64 = order.parse().map_err(|_| corrupt())?;
        if key != record.key || !(1..=MAX_ORDER).contains(&number) || number.to_string() != order {
            return Err(corrupt());
        }
        if prefix.is_empty()
            || id == prefix
            || id
                .strip_prefix(prefix.trim_end_matches('/'))
                .is_some_and(|tail| tail.starts_with('/'))
        {
            let (_, bytes) = record.value.get().and_then(stored_content).ok_or_else(corrupt)?;
            if sha256::hex(&sha256::digest(bytes)) != hash {
                return Err(corrupt());
            }
            accept(
                Version {
                    id: id.to_owned(),
                    order: number,
                    sha256: hash.to_owned(),
                },
                bytes,
            );
        }
    }
    Ok(())
}

pub fn ids(node: &Node, prefix: &str) -> Result<Vec<Version>> {
    let mut versions = Vec::new();
    visit(node, prefix, |version, _| versions.push(version))?;
    versions.sort_unstable();
    Ok(versions)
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

/// Return the file bytes of an immutable, digest-qualified ID.
pub fn get(node: &Node, id: &str) -> Result<Option<Vec<u8>>> {
    parts(id).ok_or_else(|| invalid("invalid memory id"))?;
    let mut content = None;
    visit(node, id, |_, bytes| {
        if content.is_none() {
            content = Some(bytes.to_vec());
        }
    })?;
    Ok(content)
}

/// Source order is scoped to one SOW. Keep both sides of a divergent revision.
pub fn chain(node: &Node, prefix: &str) -> Result<Vec<Version>> {
    let mut versions = ids(node, prefix)?;
    fn key(v: &Version) -> &str {
        v.id.rsplitn(3, '/').last().unwrap()
    }
    versions.sort_unstable_by(|left, right| {
        key(left)
            .cmp(key(right))
            .then(left.order.cmp(&right.order))
            .then(left.id.cmp(&right.id))
    });
    Ok(versions)
}
