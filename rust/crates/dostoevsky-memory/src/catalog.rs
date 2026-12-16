pub mod resume;
mod tree;
pub use tree::{valid_lookup_id, Tree};

use crate::{catalog_view, CatalogView, Node, Result, SnapshotPin};

#[derive(Debug, PartialEq, Eq)]
pub enum Identity {
    Document(String),
    Quarantined,
    Missing,
}

#[derive(Debug)]
pub struct Document {
    pub path: String,
    pub identity: Identity,
    pub parent: Option<String>,
    pub root: bool,
    pub imported_from: Option<String>,
}

pub fn valid_doc_id(id: &str) -> bool {
    let Some(value) = id.strip_prefix("d-") else {
        return false;
    };
    value.len() == 26
        && matches!(value.as_bytes()[0], b'0'..=b'7')
        && value.bytes().all(|b| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&b))
}

fn line(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn header(bytes: &[u8]) -> Option<&[u8]> {
    let mut lines = bytes.split_inclusive(|&b| b == b'\n');
    let first = lines.next()?;
    if line(first.strip_suffix(b"\n")?) != b"---" {
        return None;
    }
    let start = first.len();
    let mut end = start;
    for row in lines {
        if line(row.strip_suffix(b"\n").unwrap_or(row)) == b"---" {
            return Some(&bytes[start..end]);
        }
        end += row.len();
    }
    None
}

fn scalar(raw: &str) -> &str {
    let raw = raw.trim();
    let mut chars = raw.char_indices().peekable();
    if let Some((_, quote @ ('"' | '\''))) = chars.next() {
        while let Some((end, c)) = chars.next() {
            if c == '\\' && quote == '"' {
                chars.next();
            } else if c == quote {
                if quote == '\'' && chars.next_if(|(_, next)| *next == quote).is_some() {
                    continue;
                }
                let tail = &raw[end + 1..];
                if tail.is_empty() || (tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#')) {
                    return &raw[1..end];
                }
                break;
            }
        }
        return raw;
    }
    if raw.starts_with('#') {
        return "";
    }
    for (i, _) in raw.match_indices('#') {
        if raw[..i].ends_with(char::is_whitespace) {
            return raw[..i].trim_end();
        }
    }
    raw
}

fn metadata(bytes: &[u8]) -> impl Iterator<Item = (&str, &str)> {
    bytes.split(|&b| b == b'\n').filter_map(|line| {
        let (key, raw) = std::str::from_utf8(line).ok()?.split_once(':')?;
        Some((key, scalar(raw)))
    })
}

fn project(path: &str, bytes: &[u8]) -> Document {
    let fields = header(bytes);
    let mut doc_id = None;
    let mut parent = None;
    let mut root = false;
    let mut imported_from = None;
    for (key, value) in metadata(fields.unwrap_or_default()) {
        match key {
            "doc_id" => doc_id = Some(value),
            "parent" => parent = (!value.is_empty()).then(|| value.to_owned()),
            "root" => root = value == "true",
            "imported_from" => imported_from = Some(value.to_owned()),
            _ => {}
        }
    }
    let identity = match doc_id {
        Some(id) if valid_doc_id(id) => Identity::Document(id.to_owned()),
        None if imported_from.is_some() || (fields.is_none() && path.starts_with("quarantine/")) => {
            Identity::Quarantined
        }
        _ => Identity::Missing,
    };
    Document {
        path: path.to_owned(),
        identity,
        parent,
        root,
        imported_from,
    }
}

/// Each version already carries the verified content digest. Only its path and
/// selected front-matter fields survive the scan.
pub fn documents(node: &Node, pin: Option<&SnapshotPin<'_>>) -> Result<CatalogView<Document>> {
    catalog_view(node, pin, project)
}

/// Read current documents through the persistent index when available.
pub fn documents_indexed(
    node: &Node,
    store_dir: &std::path::Path,
    pin: Option<&SnapshotPin<'_>>,
) -> Result<CatalogView<Document>> {
    let (view, _) = crate::index::catalog_view_indexed(node, store_dir, pin, |_, path, bytes| project(path, bytes))?;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_parent_is_absent() {
        for value in ["", r#""""#] {
            let bytes = format!("---\nroot: true\nparent: {value}\n---");
            assert_eq!(project("root.md", bytes.as_bytes()).parent, None);
        }
    }

    #[test]
    fn reads_trailing_comments_outside_quoted_values() {
        let doc = project("docs/a", b"---\nparent: d-0aaaaaaaaaaaaaaaaaaaaaaaaa # note\nroot: true # declaration\nimported_from: 'old # one' # retained inside quotes\n---");
        assert_eq!(doc.parent.as_deref(), Some("d-0aaaaaaaaaaaaaaaaaaaaaaaaa"));
        assert_eq!(doc.imported_from.as_deref(), Some("old # one"));
        assert!(doc.root);
        assert_eq!(scalar("source#fragment # note"), "source#fragment");
    }

    #[test]
    fn projects_header_without_decoding_or_retaining_the_body() {
        let id = "d-0aaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut bytes = format!("---\r\ndoc_id: '{id}'\r\nparent: {id}\r\nroot: true\r\n---\r\n").into_bytes();
        bytes.extend_from_slice(b"\xff\ndoc_id: ignored\n");
        let doc = project("docs/a", &bytes);
        assert_eq!(doc.identity, Identity::Document(id.into()));
        assert_eq!(doc.parent.as_deref(), Some(id));
        assert!(doc.root);
    }

    #[test]
    fn distinguishes_an_import_from_a_missing_or_malformed_id() {
        for (path, bytes, want) in [
            ("docs/a", "body", Identity::Missing),
            ("quarantine/a", "body", Identity::Quarantined),
            ("quarantine/a", "---\n---\nbody", Identity::Missing),
            ("docs/a", "---\nimported_from: old\n---", Identity::Quarantined),
            (
                "quarantine/a",
                "---\nimported_from: old\ndoc_id: bad\n---",
                Identity::Missing,
            ),
        ] {
            assert_eq!(project(path, bytes.as_bytes()).identity, want);
        }
    }
}
