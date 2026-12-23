//! Compact handles, canonical event tags, causal chain traversal, and offset slice fetching.
use crate::{checked_content, corrupt, invalid, producer_parts, TOPIC};
use dostoevsky_core::errors::{Error, Kind, Result};
use dostoevsky_core::node::{Context, Node, Partition};
use dostoevsky_format::base64;
use std::collections::BTreeSet;

const MAX_TAG_BYTES: usize = 64;
const MAX_STATE_KEY_BYTES: usize = 128;
const MAX_SUMMARY_BYTES: usize = 120;

/// Metadata extracted from a stored document's optional YAML front matter and body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventMeta {
    pub parent_offset: Option<u64>,
    pub state_key: Option<String>,
    pub supersedes_offset: Option<u64>,
    pub tags: Vec<String>,
    pub summary: String,
}

/// Compact handle row representing one stored event without its full payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandleRow {
    pub handle: String,
    pub offset: i64,
    pub key: String,
    pub revision_id: String,
    pub order: u64,
    pub path: String,
    pub sha256: String,
    pub parent_offset: Option<u64>,
    pub state_key: Option<String>,
    pub supersedes_offset: Option<u64>,
    pub tags: Vec<String>,
    pub summary: String,
}

/// Result of walking `parent_offset` links backward from a starting offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CausalWalkResult {
    pub start_offset: u64,
    pub depth: usize,
    pub chain: Vec<HandleRow>,
    pub integrity: &'static str,
}

/// One payload slice returned by `fetch_slice`.
/// `content` is `Some` when the returned slice is valid UTF-8, and `None` for non-UTF-8 bytes;
/// `content_base64` always carries the exact lossless bytes of the returned slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SliceItem {
    pub handle: String,
    pub offset: i64,
    pub key: String,
    pub revision_id: String,
    pub order: u64,
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
    pub truncated: bool,
    pub content: Option<String>,
    pub content_base64: String,
}

/// Format a deterministic compact handle for a stored event.
pub fn format_handle(offset: i64, revision_id: &str, order: u64) -> String {
    format!("mem://{offset}/{revision_id}/{order}")
}

/// Validate and normalize one canonical tag (1..=64 ASCII bytes in `[a-z0-9_.:/-]`).
pub fn normalize_tag(raw: &str) -> Option<String> {
    normalize_ident(raw, MAX_TAG_BYTES)
}

/// Validate and normalize one deterministic state key (1..=128 ASCII bytes in `[a-z0-9_.:/-]`).
pub fn normalize_state_key(raw: &str) -> Option<String> {
    normalize_ident(raw, MAX_STATE_KEY_BYTES)
}

fn normalize_ident(raw: &str, max_bytes: usize) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if trimmed.is_empty() || trimmed.len() > max_bytes {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len());
    for b in trimmed.bytes() {
        let lower = b.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, b'_' | b'-' | b'.' | b':' | b'/') {
            out.push(lower as char);
        } else {
            return None;
        }
    }
    Some(out)
}

/// Parse and deduplicate a list of query tags.
pub fn parse_query_tags(raw_tags: &[&str]) -> Result<Vec<String>> {
    let mut out = BTreeSet::new();
    for raw in raw_tags {
        let tag = normalize_tag(raw).ok_or_else(|| invalid("invalid canonical tag"))?;
        out.insert(tag);
    }
    Ok(out.into_iter().collect())
}

pub(crate) fn truncate_utf8(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

pub(crate) fn strip_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

pub(crate) fn split_front_matter(bytes: &[u8]) -> (Option<&[u8]>, &[u8]) {
    let mut lines = bytes.split_inclusive(|&b| b == b'\n');
    let Some(first) = lines.next() else {
        return (None, bytes);
    };
    let Some(first_no_nl) = first.strip_suffix(b"\n") else {
        return (None, bytes);
    };
    if strip_cr(first_no_nl) != b"---" {
        return (None, bytes);
    }
    let start = first.len();
    let mut end = start;
    for row in lines {
        if strip_cr(row.strip_suffix(b"\n").unwrap_or(row)) == b"---" {
            let body_start = end + row.len();
            return (Some(&bytes[start..end]), &bytes[body_start..]);
        }
        end += row.len();
    }
    (None, bytes)
}

fn first_summary_line(body: &[u8]) -> String {
    for raw_line in body.split(|&b| b == b'\n') {
        if let Ok(text) = std::str::from_utf8(strip_cr(raw_line)) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return truncate_utf8(trimmed, MAX_SUMMARY_BYTES).0.to_owned();
            }
        }
    }
    String::new()
}

/// Extract optional `parent_offset`, `state_key`, `supersedes_offset`, canonical `tags`,
/// and one-line `summary` from a document's YAML front matter and body.
pub fn extract_meta(bytes: &[u8]) -> EventMeta {
    let (header, body) = split_front_matter(bytes);
    let mut parent_offset = None;
    let mut state_key = None;
    let mut supersedes_offset = None;
    let mut explicit_supersedes_offset = false;
    let mut tags = BTreeSet::new();
    let mut summary = None;
    if let Some(header_bytes) = header {
        for raw_line in header_bytes.split(|&b| b == b'\n') {
            let Ok(line) = std::str::from_utf8(strip_cr(raw_line)) else {
                continue;
            };
            let Some((key, raw_val)) = line.split_once(':') else {
                continue;
            };
            let val = raw_val.trim();
            match key.trim() {
                "parent_offset" => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'');
                    if let Ok(off) = clean.parse::<u64>() {
                        parent_offset = Some(off);
                    }
                }
                "state_key" => {
                    if let Some(sk) = normalize_state_key(val) {
                        state_key = Some(sk);
                    }
                }
                "supersedes_offset" => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'');
                    if let Ok(off) = clean.parse::<u64>() {
                        supersedes_offset = Some(off);
                        explicit_supersedes_offset = true;
                    }
                }
                "supersedes" if !explicit_supersedes_offset => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'');
                    if let Ok(off) = clean.parse::<u64>() {
                        supersedes_offset = Some(off);
                    }
                }
                "tags" => {
                    let inner = val.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(val);
                    for part in inner.split(',') {
                        if let Some(tag) = normalize_tag(part) {
                            tags.insert(tag);
                        }
                    }
                }
                "summary" => {
                    let clean = val.trim_matches(|c| c == '"' || c == '\'').trim();
                    if !clean.is_empty() {
                        summary = Some(truncate_utf8(clean, MAX_SUMMARY_BYTES).0.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    EventMeta {
        parent_offset,
        state_key,
        supersedes_offset,
        tags: tags.into_iter().collect(),
        summary: summary.unwrap_or_else(|| first_summary_line(body)),
    }
}

fn read_handle_at(node: &Node, offset: u64) -> Result<Option<(HandleRow, Vec<u8>)>> {
    let partition = Partition::new(TOPIC, 0);
    let context = Context::background();
    let record = match node.read(&context, &partition, offset as i64, false) {
        Ok(r) => r,
        Err(e) if e.is(Kind::Empty) => return Ok(None),
        Err(e) => return Err(e),
    };
    let (id, key, hash, order) = producer_parts(&record.id).ok_or_else(|| corrupt(&record))?;
    if record.key != key {
        return Err(corrupt(&record));
    }
    let (path, bytes) = checked_content(&record, hash)?;
    let meta = extract_meta(bytes);
    let row = HandleRow {
        handle: format_handle(record.offset, id, order),
        offset: record.offset,
        key: key.to_owned(),
        revision_id: id.to_owned(),
        order,
        path: path.to_owned(),
        sha256: hash.to_owned(),
        parent_offset: meta.parent_offset,
        state_key: meta.state_key,
        supersedes_offset: meta.supersedes_offset,
        tags: meta.tags,
        summary: meta.summary,
    };
    Ok(Some((row, bytes.to_vec())))
}

/// Walk `parent_offset` causal links backward from `start_offset` up to `max_depth` hops.
/// Each hop reads a single offset directly from the authoritative log.
pub fn walk_causal(node: &Node, start_offset: u64, max_depth: usize) -> Result<CausalWalkResult> {
    if max_depth == 0 || max_depth > 10_000 {
        return Err(invalid("depth must be in 1..=10000"));
    }
    let Some((first, _)) = read_handle_at(node, start_offset)? else {
        return Err(Error::new(Kind::Empty, format!("offset {start_offset} not found")));
    };
    let mut visited = BTreeSet::new();
    visited.insert(start_offset);
    let mut cur_offset = start_offset;
    let mut next_parent = first.parent_offset;
    let mut chain = vec![first];
    let mut integrity = "ok";

    while let Some(parent) = next_parent {
        if parent >= cur_offset {
            integrity = "parent-invalid-order";
            break;
        }
        if !visited.insert(parent) {
            integrity = "cycle-detected";
            break;
        }
        if chain.len() >= max_depth {
            integrity = "depth-limit";
            break;
        }
        match read_handle_at(node, parent)? {
            Some((row, _)) => {
                cur_offset = parent;
                next_parent = row.parent_offset;
                chain.push(row);
            }
            None => {
                integrity = "parent-missing";
                break;
            }
        }
    }

    Ok(CausalWalkResult {
        start_offset,
        depth: chain.len(),
        chain,
        integrity,
    })
}

/// Fetch exact payloads for the requested offsets via direct O(1) reads.
pub fn fetch_slice(node: &Node, offsets: &[u64], max_bytes: Option<usize>) -> Result<Vec<SliceItem>> {
    if offsets.is_empty() {
        return Err(invalid("expected at least one offset"));
    }
    let mut items = Vec::with_capacity(offsets.len());
    for &offset in offsets {
        let Some((row, bytes)) = read_handle_at(node, offset)? else {
            return Err(Error::new(Kind::Empty, format!("offset {offset} not found")));
        };
        let total_bytes = bytes.len();
        let (slice, truncated, content) = match std::str::from_utf8(&bytes) {
            Ok(text) => match max_bytes {
                Some(limit) => {
                    let (cut, was_cut) = truncate_utf8(text, limit);
                    (cut.as_bytes(), was_cut, Some(cut.to_owned()))
                }
                None => (bytes.as_slice(), false, Some(text.to_owned())),
            },
            Err(_) => match max_bytes {
                Some(limit) if limit < total_bytes => (&bytes[..limit], true, None),
                _ => (bytes.as_slice(), false, None),
            },
        };
        let content_base64 = base64::encode(slice);
        items.push(SliceItem {
            handle: row.handle,
            offset: row.offset,
            key: row.key,
            revision_id: row.revision_id,
            order: row.order,
            path: row.path,
            sha256: row.sha256,
            bytes: total_bytes,
            truncated,
            content,
            content_base64,
        });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_format::sha256;
    use std::path::PathBuf;

    fn temp_store_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "dostoevsky-memory-handles-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        dostoevsky_core::goos::mkdir_all(&base).unwrap();
        base
    }

    fn put_doc(node: &std::sync::Arc<Node>, key: &str, body: &[u8]) {
        let digest = sha256::hex(&sha256::digest(body));
        let id = format!("{key}/a/{digest}");
        crate::PreparedPut::from_bytes(&id, &digest, body, 1, "doc.md")
            .unwrap()
            .publish(node)
            .unwrap();
    }

    #[test]
    fn extracts_front_matter_meta_and_fallback_summary() {
        let doc = b"---\nparent_offset: 7\nstate_key: Entity:User_123:Role\nsupersedes_offset: 3\ntags: [Task:42, role:builder, TYPE:ERROR]\nsummary: OOM on worker\n---\nFull stack trace here\n";
        let meta = extract_meta(doc);
        assert_eq!(meta.parent_offset, Some(7));
        assert_eq!(meta.state_key.as_deref(), Some("entity:user_123:role"));
        assert_eq!(meta.supersedes_offset, Some(3));
        assert_eq!(meta.tags, vec!["role:builder", "task:42", "type:error"]);
        assert_eq!(meta.summary, "OOM on worker");

        let alias_doc = b"---\nsupersedes: 12\n---\nbody\n";
        assert_eq!(extract_meta(alias_doc).supersedes_offset, Some(12));

        let plain = b"\n  First body line of record  \nSecond line\n";
        let plain_meta = extract_meta(plain);
        assert_eq!(plain_meta.parent_offset, None);
        assert_eq!(plain_meta.state_key, None);
        assert_eq!(plain_meta.supersedes_offset, None);
        assert!(plain_meta.tags.is_empty());
        assert_eq!(plain_meta.summary, "First body line of record");
    }

    #[test]
    fn walks_causal_chain_of_depth_100_and_flags_invalid_parent() {
        let dir = temp_store_dir("causal");
        let node = crate::open(&dir).unwrap();
        for i in 0u64..100 {
            let body = if i == 0 {
                format!("---\ntags: [task:chain]\nsummary: step {i}\n---\nbody {i}\n")
            } else {
                format!(
                    "---\nparent_offset: {}\ntags: [task:chain]\nsummary: step {i}\n---\nbody {i}\n",
                    i - 1
                )
            };
            put_doc(&node, &format!("p/s/step-{i:03}"), body.as_bytes());
        }
        let walk = walk_causal(&node, 99, 200).unwrap();
        assert_eq!(walk.integrity, "ok");
        assert_eq!(walk.depth, 100);
        assert_eq!(walk.chain.first().unwrap().offset, 99);
        assert_eq!(walk.chain.last().unwrap().offset, 0);

        // Append a record with an invalid forward parent_offset (>= self).
        put_doc(
            &node,
            "p/s/bad-parent",
            b"---\nparent_offset: 100\nsummary: self loop\n---\nbad\n",
        );
        let bad = walk_causal(&node, 100, 10).unwrap();
        assert_eq!(bad.integrity, "parent-invalid-order");
        assert_eq!(bad.depth, 1);

        let slices = fetch_slice(&node, &[0, 99], Some(6)).unwrap();
        assert_eq!(slices.len(), 2);
        assert!(slices[0].truncated);
        assert_eq!(slices[0].content.as_deref().map(str::len), Some(6));
        assert_eq!(
            base64::decode(&slices[0].content_base64).unwrap(),
            slices[0].content.as_deref().unwrap().as_bytes()
        );

        // Non-UTF-8 payload must preserve exact bytes in content_base64 with content = None.
        let raw_bin = b"\xff\xfe\x00binary-payload";
        put_doc(&node, "p/s/bin-doc", raw_bin);
        let bin_slice = fetch_slice(&node, &[101], None).unwrap();
        assert_eq!(bin_slice.len(), 1);
        assert_eq!(bin_slice[0].content, None);
        assert!(!bin_slice[0].truncated);
        assert_eq!(bin_slice[0].bytes, raw_bin.len());
        assert_eq!(base64::decode(&bin_slice[0].content_base64).unwrap(), raw_bin);
        assert_eq!(bin_slice[0].sha256, sha256::hex(&sha256::digest(raw_bin)));

        node.close().unwrap();
        let _ = dostoevsky_core::goos::remove_all(&dir);
    }
}
