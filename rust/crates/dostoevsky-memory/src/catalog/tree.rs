use super::{documents, valid_doc_id, Document, Identity};
use crate::{Node, Result, SnapshotPin, Version};
use dostoevsky_format::gojson::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn valid_lookup_id(id: &str) -> bool {
    valid_doc_id(id)
        || id
            .strip_prefix("q-")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

type Row = (Version, Document);

pub struct Tree {
    snapshot: String,
    claims: BTreeMap<String, Vec<Row>>,
    tied_ids: BTreeSet<String>,
    unidentified: Vec<String>,
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::Null, Value::text)
}

impl Tree {
    pub fn read(node: &Node, pin: Option<&SnapshotPin<'_>>) -> Result<Self> {
        let view = documents(node, pin)?;
        Ok(Self::from_view(view))
    }

    pub fn read_indexed(node: &Node, store_dir: &std::path::Path, pin: Option<&SnapshotPin<'_>>) -> Result<Self> {
        let view = super::documents_indexed(node, store_dir, pin)?;
        Ok(Self::from_view(view))
    }

    fn from_view(view: crate::CatalogView<Document>) -> Self {
        let rows = view.streams.into_values().flat_map(|stream| {
            let tied = stream.len() > 1;
            stream.into_iter().map(move |row| (tied, row))
        });
        Self::from_rows(view.snapshot, rows)
    }

    pub(super) fn from_rows(snapshot: String, rows: impl IntoIterator<Item = (bool, Row)>) -> Self {
        let mut claims = BTreeMap::<String, Vec<Row>>::new();
        let mut unidentified = Vec::new();
        let mut tied_ids = BTreeSet::new();
        for (tied, (version, doc)) in rows {
            let id = match &doc.identity {
                Identity::Document(id) => {
                    if tied {
                        tied_ids.insert(id.clone());
                    }
                    id.clone()
                }
                Identity::Quarantined => format!("q-{}", version.sha256),
                Identity::Missing => {
                    unidentified.push(version.id);
                    continue;
                }
            };
            claims.entry(id).or_default().push((version, doc));
        }
        for (id, rows) in &mut claims {
            rows.sort_by(|a, b| a.0.id.cmp(&b.0.id));
            // Quarantine IDs are content hashes. Use the lowest revision ID as the representative.
            if id.starts_with("q-") {
                rows.truncate(1);
            }
        }
        Self {
            snapshot,
            claims,
            tied_ids,
            unidentified,
        }
    }

    fn rows(&self, id: &str) -> &[Row] {
        self.claims.get(id).map(Vec::as_slice).unwrap_or_default()
    }

    fn status(&self, id: &str) -> &'static str {
        match self.rows(id) {
            [] => "missing",
            [(_, doc)] if doc.identity == Identity::Quarantined => "quarantined",
            [_] if !self.tied_ids.contains(id) => "current",
            _ => "ambiguous",
        }
    }

    pub fn lookup(&self, id: &str, scope: Option<&str>) -> (Value, u8) {
        let status = self.status(id);
        let mut current = Value::Null;
        let mut parent = Value::Null;
        let mut root = false;
        let mut candidates = None;
        let exit = match self.rows(id) {
            [] => 5,
            [(v, d)] if status != "ambiguous" => {
                current = Value::Object(vec![
                    ("revision_id".into(), Value::text(&v.id)),
                    ("order".into(), Value::Number(v.order.to_string())),
                    ("sha256".into(), Value::text(&v.sha256)),
                    ("path".into(), Value::text(&d.path)),
                ]);
                if status == "current" {
                    root = d.root;
                    if let Some(p) = &d.parent {
                        parent = Value::Object(vec![
                            ("id".into(), Value::text(p)),
                            ("status".into(), Value::text(self.status(p))),
                        ]);
                    }
                }
                0
            }
            rows => {
                candidates = Some(Value::Array(
                    rows.iter()
                        .map(|(v, d)| {
                            Value::Object(vec![
                                ("revision_id".into(), Value::text(&v.id)),
                                ("path".into(), Value::text(&d.path)),
                            ])
                        })
                        .collect(),
                ));
                6
            }
        };
        let mut fields = vec![
            ("id".into(), Value::text(id)),
            ("snapshot".into(), Value::text(&self.snapshot)),
            ("status".into(), Value::text(status)),
            ("scope".into(), optional(scope)),
            ("is_root".into(), Value::Bool(root)),
            ("current".into(), current),
            ("parent".into(), parent),
        ];
        if let Some(candidates) = candidates {
            fields.push(("candidates".into(), candidates));
        }
        (Value::Object(fields), exit)
    }

    pub(super) fn finding_rows(&self) -> BTreeSet<(&'static str, Option<&str>, Option<&str>)> {
        let mut findings = BTreeSet::new();
        let mut roots = Vec::new();
        let mut parents = BTreeMap::new();
        for rev in &self.unidentified {
            findings.insert(("no-doc-id", None, Some(rev.as_str())));
        }
        for (id, rows) in &self.claims {
            let id = id.as_str();
            if rows.iter().all(|(_, d)| d.identity == Identity::Quarantined) {
                continue;
            }
            if self.status(id) == "ambiguous" {
                findings.insert(("ambiguous", Some(id), None));
                continue;
            }
            let (v, d) = &rows[0];
            let rev = Some(v.id.as_str());
            if d.root {
                roots.push((Some(id), rev));
                if d.parent.is_some() {
                    findings.insert(("root-with-parent", Some(id), rev));
                }
            } else if d.parent.as_deref().is_none_or(|p| self.status(p) != "current") {
                findings.insert(("parent-not-resolved", Some(id), rev));
            }
            parents.insert(id, (d, rev));
        }
        match roots.as_slice() {
            [] if !findings.is_empty() || !parents.is_empty() => {
                findings.insert(("no-root", None, None));
            }
            [] | [_] => {}
            _ => {
                for (id, rev) in roots {
                    findings.insert(("several-roots", id, rev));
                }
            }
        }
        // Cache completed walks. Each edge is traversed at most once.
        let mut resolved = BTreeMap::new();
        for start in parents.keys().copied() {
            let mut current = start;
            let mut path = Vec::new();
            let mut positions = BTreeMap::new();
            let reachable = loop {
                if let Some(&answer) = resolved.get(current) {
                    break answer;
                }
                let Some(&(doc, _)) = parents.get(current) else {
                    break false;
                };
                if doc.root {
                    resolved.insert(current, true);
                    break true;
                }
                if let Some(&index) = positions.get(current) {
                    for &id in &path[index..] {
                        findings.insert(("cycle", Some(id), parents[id].1));
                    }
                    break false;
                }
                positions.insert(current, path.len());
                path.push(current);
                let Some(p) = doc.parent.as_deref() else {
                    break false;
                };
                current = p;
            };
            for id in path {
                resolved.insert(id, reachable);
                let rev = parents[id].1;
                if !reachable
                    && !findings.contains(&("parent-not-resolved", Some(id), rev))
                    && !findings.contains(&("cycle", Some(id), rev))
                {
                    findings.insert(("unreachable", Some(id), rev));
                }
            }
        }
        findings
    }

    pub fn findings(&self) -> Value {
        Value::Array(
            self.finding_rows()
                .into_iter()
                .map(|(kind, id, rev)| {
                    Value::Object(vec![
                        ("finding".into(), Value::text(kind)),
                        ("doc_id".into(), optional(id)),
                        ("revision_id".into(), optional(rev)),
                    ])
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        Tree {
            snapshot: String::new(),
            claims: BTreeMap::new(),
            tied_ids: BTreeSet::new(),
            unidentified: vec![],
        }
    }

    fn row(id: &str, identity: Identity, parent: Option<&str>) -> Row {
        (
            Version {
                id: id.into(),
                order: 1,
                sha256: String::new(),
            },
            Document {
                path: String::new(),
                identity,
                parent: parent.map(str::to_owned),
                root: false,
                imported_from: None,
            },
        )
    }

    #[test]
    fn empty_and_quarantined_only_stores_have_no_findings() {
        let mut tree = tree();
        let empty = Value::Array(vec![]);
        assert_eq!(tree.findings(), empty);
        let rows = tree.claims.entry("q-same".into()).or_default();
        rows.push(row("one", Identity::Quarantined, None));
        assert_eq!(tree.findings(), empty);
        tree.claims
            .get_mut("q-same")
            .unwrap()
            .push(row("two", Identity::Quarantined, None));
        assert_eq!(tree.findings(), empty);
    }

    #[test]
    fn unreachable_only_applies_to_descendants_of_a_broken_link_or_cycle() {
        let mut tree = tree();
        for (id, parent) in [("lost", "b"), ("b", "missing"), ("c", "d"), ("d", "c"), ("e", "c")] {
            tree.claims
                .insert(id.into(), vec![row(id, Identity::Document(id.into()), Some(parent))]);
        }
        let expected = [
            ("cycle", Some("c")),
            ("cycle", Some("d")),
            ("no-root", None),
            ("parent-not-resolved", Some("b")),
            ("unreachable", Some("e")),
            ("unreachable", Some("lost")),
        ];
        let findings = expected
            .into_iter()
            .map(|(kind, id)| {
                Value::Object(vec![
                    ("finding".into(), Value::text(kind)),
                    ("doc_id".into(), optional(id)),
                    ("revision_id".into(), optional(id)),
                ])
            })
            .collect();
        assert_eq!(tree.findings(), Value::Array(findings));
    }
}
