//! Immutable versions stored in a single segmented topic. The node owns fsync, locking, and producer-ID deduplication.
use dostoevsky_core::errors::{Error, Kind, Result};
use dostoevsky_core::node::{Config, Context, Message, Node, Partition, MAX_VALUE};
use dostoevsky_format::{gobind::Slice, sha256};
use std::{fs::File, io::Read, path::Path, sync::Arc};

const TOPIC: &str = "memory";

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
    let key = revision.rsplit_once('/').map_or(revision, |(key, _)| key);
    if key.is_empty()
        || revision.ends_with('/')
        || digest.len() != 64
        || !digest.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    Some((key, digest))
}

pub fn put(node: &Arc<Node>, id: &str, digest: &str, path: &Path, order: u64) -> Result<()> {
    let (key, suffix) = parts(id).ok_or_else(|| invalid("invalid memory id"))?;
    if suffix != digest {
        return Err(invalid("digest differs from the id suffix"));
    }
    let file = File::open(path).map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(MAX_VALUE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::other(e.to_string()))?;
    if bytes.len() > MAX_VALUE {
        return Err(Error::new(Kind::Limit, "file exceeds the node value limit"));
    }
    if sha256::hex(&sha256::digest(&bytes)) != digest {
        return Err(invalid("file digest mismatch"));
    }
    let message = Message {
        key: key.to_owned(),
        id: format!("{id}/{order}"),
        value: Some(bytes),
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

pub fn ids(node: &Node, prefix: &str) -> Result<Vec<Version>> {
    let mut versions = Vec::new();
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
        if key != record.key || number.to_string() != order {
            return Err(corrupt());
        }
        if id.starts_with(prefix) {
            let bytes = record.value.get().ok_or_else(corrupt)?;
            if sha256::hex(&sha256::digest(bytes)) != hash {
                return Err(corrupt());
            }
            versions.push(Version {
                id: id.to_owned(),
                order: number,
                sha256: hash.to_owned(),
            });
        }
    }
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
