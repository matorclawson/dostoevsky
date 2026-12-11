mod ledger;
pub use ledger::Claim;

use super::{header, metadata, Document, Identity, Tree};
use crate::{catalog_view_at_offset, Node, Result, SnapshotPin, Version};
use dostoevsky_format::gojson::Value;
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct Handover {
    pub key: String,
    pub version: Version,
    pub path: String,
    pub content: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct PlanFields {
    pub parent: Option<String>,
    pub rev: String,
    pub status: String,
    pub your_next: String,
    pub claims: Vec<Claim>,
    ledger_unparsed: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub key: String,
    pub version: Version,
    pub path: String,
    pub doc_id: Option<String>,
    pub fields: PlanFields,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub finding: &'static str,
    pub key: Option<String>,
    pub doc_id: Option<String>,
    pub revision_id: Option<String>,
}

impl Finding {
    pub fn json(&self) -> Value {
        let optional = |value: &Option<String>| value.as_deref().map_or(Value::Null, Value::text);
        Value::Object(vec![
            ("finding".into(), Value::text(self.finding)),
            ("key".into(), optional(&self.key)),
            ("doc_id".into(), optional(&self.doc_id)),
            ("revision_id".into(), optional(&self.revision_id)),
        ])
    }
}

#[derive(Debug)]
pub struct ResumeRecords {
    pub snapshot: String,
    pub handover: Option<Handover>,
    pub plans: Vec<Plan>,
    pub findings: Vec<Finding>,
    pub warnings: Vec<&'static str>,
}

enum RecordKind {
    Other,
    Handover(i64, String, Vec<u8>),
    Plan(String, PlanFields),
}

fn project(
    agent: &str,
    owner_field: &str,
    plan_genre: &str,
    offset: i64,
    path: &str,
    bytes: &[u8],
) -> (Document, RecordKind) {
    let mut owner = None;
    let mut genre = None;
    let document = super::project(path, bytes);
    let mut fields = PlanFields::default();
    for (key, value) in metadata(header(bytes).unwrap_or_default()) {
        if key == owner_field {
            owner = Some(value);
        }
        match key {
            "genre" => genre = Some(value),
            "rev" => fields.rev = value.to_owned(),
            "status" => fields.status = value.to_owned(),
            "your_next" => fields.your_next = value.to_owned(),
            _ => {}
        }
    }
    let kind = match (owner, genre) {
        (Some(owner), Some("handover")) if owner == agent => {
            RecordKind::Handover(offset, path.to_owned(), bytes.to_vec())
        }
        (Some(owner), Some(genre)) if owner == agent && genre == plan_genre => {
            fields.parent.clone_from(&document.parent);
            match ledger::read(bytes) {
                Some(claims) => fields.claims = claims,
                None => fields.ledger_unparsed = true,
            }
            RecordKind::Plan(path.to_owned(), fields)
        }
        _ => RecordKind::Other,
    };
    (document, kind)
}

// Input maps are in key-byte order. An unresolved or ambiguous parent leaves
// its component outside the root walk. Append all such rows in key order.
fn chain_order(
    mut plans: BTreeMap<String, Plan>,
    documents: &BTreeMap<String, Option<String>>,
    findings: &mut Vec<Finding>,
) -> Vec<Plan> {
    let mut roots = Vec::new();
    let mut children = BTreeMap::<String, Vec<String>>::new();
    for (key, plan) in &plans {
        if let Some(parent) = &plan.fields.parent {
            let Some(Some(parent_key)) = documents.get(parent) else {
                findings.push(Finding {
                    finding: "parent-not-resolved",
                    key: Some(key.clone()),
                    doc_id: plan.doc_id.clone(),
                    revision_id: Some(plan.version.id.clone()),
                });
                continue;
            };
            if plans.contains_key(parent_key) {
                children.entry(parent_key.clone()).or_default().push(key.clone());
                continue;
            }
        }
        roots.push(key.clone());
    }
    roots.reverse();
    let mut ordered = Vec::with_capacity(plans.len());
    while let Some(key) = roots.pop() {
        if let Some(row) = plans.remove(&key) {
            ordered.push(row);
            roots.extend(children.remove(&key).unwrap_or_default().into_iter().rev());
        }
    }
    ordered.extend(plans.into_values());
    ordered
}

/// Resolve current versions before filtering by agent. Only handovers carry body bytes.
pub fn records(node: &Node, pin: Option<&SnapshotPin<'_>>, agent: &str) -> Result<ResumeRecords> {
    records_with_fields(node, pin, agent, "agent", "plan")
}

pub fn records_with_fields(
    node: &Node,
    pin: Option<&SnapshotPin<'_>>,
    agent: &str,
    owner_field: &str,
    plan_genre: &str,
) -> Result<ResumeRecords> {
    let view = catalog_view_at_offset(node, pin, |offset, path, bytes| {
        project(agent, owner_field, plan_genre, offset, path, bytes)
    })?;
    Ok(from_view(view, vec!["full-scan"]))
}

pub fn records_with_fields_indexed(
    node: &Node,
    store_dir: &std::path::Path,
    pin: Option<&SnapshotPin<'_>>,
    agent: &str,
    owner_field: &str,
    plan_genre: &str,
) -> Result<ResumeRecords> {
    let (view, warnings) = crate::index::catalog_view_indexed(node, store_dir, pin, |offset, path, bytes| {
        project(agent, owner_field, plan_genre, offset, path, bytes)
    })?;
    Ok(from_view(view, warnings))
}

fn from_view(view: crate::CatalogView<(Document, RecordKind)>, warnings: Vec<&'static str>) -> ResumeRecords {
    let mut graph_rows = Vec::new();
    let mut handovers_with_parent = std::collections::BTreeSet::new();
    let mut agent_revisions = BTreeMap::new();
    let mut agent_documents = BTreeMap::<String, Vec<String>>::new();
    let mut last = None;
    let mut plans = BTreeMap::new();
    let mut documents = BTreeMap::new();
    let mut findings = Vec::new();
    for (key, candidates) in view.streams {
        let tied = candidates.len() > 1;
        if tied
            && candidates
                .iter()
                .any(|(_, (_, kind))| !matches!(kind, RecordKind::Other))
        {
            findings.push(Finding {
                finding: "ambiguous",
                key: Some(key.clone()),
                doc_id: None,
                revision_id: None,
            });
        }
        for (version, (document, kind)) in candidates {
            let doc_id = match &document.identity {
                Identity::Document(id) => Some(id.clone()),
                _ => None,
            };
            if !tied && matches!(kind, RecordKind::Handover(..)) && document.parent.is_some() {
                handovers_with_parent.insert(version.id.clone());
            }
            graph_rows.push((tied, (version.clone(), document)));
            if !tied && !matches!(kind, RecordKind::Other) {
                agent_revisions.insert(version.id.clone(), key.clone());
                if let Some(id) = &doc_id {
                    agent_documents.entry(id.clone()).or_default().push(key.clone());
                }
            }
            if let Some(id) = &doc_id {
                documents
                    .entry(id.clone())
                    .and_modify(|owner| *owner = None)
                    .or_insert_with(|| (!tied).then(|| key.clone()));
            }
            if tied {
                continue;
            }
            match kind {
                RecordKind::Handover(offset, path, content) => {
                    if last.as_ref().is_none_or(|(previous, _)| offset > *previous) {
                        last = Some((
                            offset,
                            Handover {
                                key: key.clone(),
                                version,
                                path,
                                content,
                            },
                        ));
                    }
                }
                RecordKind::Plan(path, fields) => {
                    if fields.ledger_unparsed {
                        findings.push(Finding {
                            finding: "ledger-unparsed",
                            key: Some(key.clone()),
                            doc_id: doc_id.clone(),
                            revision_id: Some(version.id.clone()),
                        });
                    }
                    if doc_id.is_none() {
                        findings.push(Finding {
                            finding: "no-doc-id",
                            key: Some(key.clone()),
                            doc_id: None,
                            revision_id: Some(version.id.clone()),
                        });
                    }
                    plans.insert(
                        key.clone(),
                        Plan {
                            key: key.clone(),
                            version,
                            path,
                            doc_id,
                            fields,
                        },
                    );
                }
                RecordKind::Other => {}
            }
        }
    }
    let plans = chain_order(plans, &documents, &mut findings);
    let broken_parents: std::collections::BTreeSet<_> = findings
        .iter()
        .filter(|f| f.finding == "parent-not-resolved")
        .filter_map(|f| f.revision_id.clone())
        .collect();
    let tree = Tree::from_rows(view.snapshot.clone(), graph_rows);
    for (kind, id, revision) in tree.finding_rows() {
        let Some(id) = id else { continue };
        if kind == "unreachable" && revision.is_some_and(|rev| broken_parents.contains(rev)) {
            continue;
        }
        // The catalog also flags documents with no parent at all. A resume
        // packet reports a broken link only when a parent was declared.
        if kind == "parent-not-resolved" && !revision.is_some_and(|rev| handovers_with_parent.contains(rev)) {
            continue;
        }
        let keys = match (kind, revision) {
            ("parent-not-resolved" | "cycle" | "unreachable" | "root-with-parent" | "several-roots", Some(rev)) => {
                agent_revisions.get(rev).map(std::slice::from_ref)
            }
            ("ambiguous", None) => agent_documents.get(id).map(Vec::as_slice),
            _ => None,
        };
        for key in keys.unwrap_or_default() {
            findings.push(Finding {
                finding: kind,
                key: Some(key.clone()),
                doc_id: Some(id.to_owned()),
                revision_id: revision.map(str::to_owned),
            });
        }
    }
    if last.is_none() {
        findings.push(Finding {
            finding: "no-handover",
            key: None,
            doc_id: None,
            revision_id: None,
        });
    }
    ResumeRecords {
        snapshot: view.snapshot,
        handover: last.map(|(_, row)| row),
        plans,
        findings,
        warnings,
    }
}

pub fn latest_handover(node: &Node, pin: Option<&SnapshotPin<'_>>, agent: &str) -> Result<(String, Option<Handover>)> {
    let result = records(node, pin, agent)?;
    Ok((result.snapshot, result.handover))
}
