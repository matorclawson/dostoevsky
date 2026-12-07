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

fn project(path: &str, bytes: &[u8]) -> Document {
    let fields = header(bytes);
    let mut doc_id = None;
    let mut parent = None;
    let mut root = false;
    let mut imported_from = None;
    for row in fields.unwrap_or_default().split(|&b| b == b'\n') {
        let Ok(row) = std::str::from_utf8(row) else { continue };
        let Some((key, raw)) = row.split_once(':') else {
            continue;
        };
        let raw = raw.trim();
        let value = ['"', '\'']
            .into_iter()
            .find_map(|q| raw.strip_prefix(q)?.strip_suffix(q))
            .unwrap_or(raw);
        match key {
            "doc_id" => doc_id = Some(value),
            "parent" => parent = Some(value.to_owned()),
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

#[cfg(test)]
mod tests {
    use super::*;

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
