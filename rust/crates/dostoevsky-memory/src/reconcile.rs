//! Compare a JSON-lines Git manifest with the immutable revisions in the store.
use super::{invalid, scan_snapshot, validate_put, PreparationError, PreparedPut};
use dostoevsky_core::{errors::Result, node::Node};
use dostoevsky_format::gojson::{parse, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::Arc,
};

struct Entry {
    id: String,
    order: u64,
    digest: String,
    repo_path: String,
    file: PathBuf,
}

pub struct Manifest(Vec<Entry>);

impl Manifest {
    pub fn read(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| invalid(&format!("{}: {e}", path.display())))?;
        let mut entries = Vec::new();
        let mut producers = BTreeSet::new();
        for (i, line) in BufReader::new(file).lines().enumerate() {
            let bad = || invalid(&format!("invalid manifest line {}", i + 1));
            let line = line.map_err(|_| bad())?;
            let value = parse(line.as_bytes()).map_err(|_| bad())?;
            let Value::Object(fields) = &value else {
                return Err(bad());
            };
            let mut values = BTreeMap::new();
            for (key, value) in fields {
                if values.insert(key.as_str(), value).is_some() {
                    return Err(bad());
                }
            }
            let string = |name: &str| match values.get(name) {
                Some(Value::String(s)) => Ok(s.to_owned()),
                _ => Err(bad()),
            };
            let Some(Value::Number(order)) = values.get("order") else {
                return Err(bad());
            };
            let entry = Entry {
                id: string("id")?,
                order: order.parse().map_err(|_| bad())?,
                digest: string("sha256")?,
                repo_path: string("repo_path")?,
                file: PathBuf::from(string("file")?),
            };
            validate_put(&entry.id, &entry.digest, entry.order, &entry.repo_path)?;
            if !producers.insert((entry.id.clone(), entry.order)) {
                return Err(invalid(&format!(
                    "duplicate producer ID/order on manifest line {}",
                    i + 1
                )));
            }
            entries.push(entry);
        }
        Ok(Self(entries))
    }

    pub fn reconcile(self, node: &Arc<Node>, dry_run: bool) -> Result<(Value, u8)> {
        let mut stored = BTreeMap::new();
        let mut snapshot = scan_snapshot(node, |id, path| {
            stored.insert(id.to_owned(), path.to_owned());
        })?;
        let mut unknown: BTreeSet<_> = stored.keys().cloned().collect();
        let mut added = BTreeSet::new();
        let mut recorded = 0;
        let mut lag = 0;
        let mut oversize = Vec::new();
        let mut refused = Vec::new();
        let mut conflicts = Vec::new();
        let total = self.0.len();

        for entry in self.0 {
            let Entry {
                id,
                order,
                digest,
                file,
                repo_path,
            } = entry;
            let producer = format!("{id}/{order}");
            unknown.remove(&producer);
            if let Some(previous) = stored.get(&producer) {
                if previous != &repo_path {
                    conflicts.push((id, order, previous.clone(), repo_path));
                    lag += 1;
                } else if !added.contains(&producer) {
                    recorded += 1;
                }
                continue;
            }
            let revision = match PreparedPut::prepare(&id, &digest, &file, order, &repo_path) {
                Ok(revision) => revision,
                Err(PreparationError::Oversize(size)) => {
                    oversize.push((repo_path, size));
                    continue;
                }
                Err(error) => {
                    let reason = match error {
                        PreparationError::Unreadable(_) => "unreadable".to_owned(),
                        PreparationError::DigestMismatch => "digest mismatch".to_owned(),
                        other => other.into_error().message().to_owned(),
                    };
                    refused.push((repo_path, reason));
                    lag += 1;
                    continue;
                }
            };
            if dry_run {
                lag += 1;
            } else {
                revision.publish(node)?;
                stored.insert(producer.clone(), repo_path);
                added.insert(producer);
            }
        }
        if !added.is_empty() {
            snapshot = scan_snapshot(node, |_, _| {})?;
        }
        oversize.sort();
        refused.sort();
        conflicts.sort();
        let code = if !conflicts.is_empty() {
            4
        } else if !refused.is_empty() || !unknown.is_empty() {
            7
        } else {
            0
        };
        let strings = |s: BTreeSet<String>| Value::Array(s.into_iter().map(Value::text).collect());
        let report = Value::Object(vec![
            ("snapshot".into(), Value::text(snapshot)),
            ("manifest".into(), Value::Number(total.to_string())),
            ("recorded".into(), Value::int(recorded)),
            ("put".into(), strings(added)),
            ("lag".into(), Value::int(lag)),
            ("unknown".into(), strings(unknown)),
            (
                "oversize".into(),
                Value::Array(
                    oversize
                        .into_iter()
                        .map(|(path, size)| {
                            Value::Object(vec![
                                ("repo_path".into(), Value::text(path)),
                                ("size".into(), Value::Number(size.to_string())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "refused".into(),
                Value::Array(
                    refused
                        .into_iter()
                        .map(|(path, reason)| {
                            Value::Object(vec![
                                ("repo_path".into(), Value::text(path)),
                                ("reason".into(), Value::text(reason)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "conflicts".into(),
                Value::Array(
                    conflicts
                        .into_iter()
                        .map(|(id, order, stored, requested)| {
                            Value::Object(vec![
                                ("id".into(), Value::text(id)),
                                ("order".into(), Value::Number(order.to_string())),
                                ("stored_repo_path".into(), Value::text(stored)),
                                ("manifest_repo_path".into(), Value::text(requested)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]);
        Ok((report, code))
    }
}
