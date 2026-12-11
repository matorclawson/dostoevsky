//! Lossless read-time projections (`--format json|table|alias`) for `mem fetch-slice`
//! and shared JSON encoding for enriched `mem probe` histograms.
use dostoevsky_format::gojson::Value;
use dostoevsky_memory as memory;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FetchFormat {
    #[default]
    Json,
    Table,
    Alias,
}

impl FetchFormat {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "json" => Some(Self::Json),
            "table" => Some(Self::Table),
            "alias" => Some(Self::Alias),
            _ => None,
        }
    }
}

const TABLE_COLUMNS: [&str; 11] = [
    "handle",
    "offset",
    "key",
    "revision_id",
    "order",
    "path",
    "sha256",
    "bytes",
    "truncated",
    "content",
    "content_base64",
];

fn item_to_object(it: &memory::handles::SliceItem) -> Value {
    Value::Object(vec![
        ("handle".into(), Value::text(&it.handle)),
        ("offset".into(), Value::Number(it.offset.to_string())),
        ("key".into(), Value::text(&it.key)),
        ("revision_id".into(), Value::text(&it.revision_id)),
        ("order".into(), Value::Number(it.order.to_string())),
        ("path".into(), Value::text(&it.path)),
        ("sha256".into(), Value::text(&it.sha256)),
        ("bytes".into(), Value::Number(it.bytes.to_string())),
        ("truncated".into(), Value::Bool(it.truncated)),
        ("content".into(), it.content.as_deref().map_or(Value::Null, Value::text)),
        ("content_base64".into(), Value::text(&it.content_base64)),
    ])
}

fn format_table(items: &[memory::handles::SliceItem]) -> Value {
    let columns = TABLE_COLUMNS.iter().map(|c| Value::text(*c)).collect();
    let rows = items
        .iter()
        .map(|it| {
            Value::Array(vec![
                Value::text(&it.handle),
                Value::Number(it.offset.to_string()),
                Value::text(&it.key),
                Value::text(&it.revision_id),
                Value::Number(it.order.to_string()),
                Value::text(&it.path),
                Value::text(&it.sha256),
                Value::Number(it.bytes.to_string()),
                Value::Bool(it.truncated),
                it.content.as_deref().map_or(Value::Null, Value::text),
                Value::text(&it.content_base64),
            ])
        })
        .collect();
    Value::Object(vec![
        ("format".into(), Value::text("table")),
        ("columns".into(), Value::Array(columns)),
        ("rows".into(), Value::Array(rows)),
    ])
}

fn encode_alias_str(raw: &str, aliases: &BTreeMap<&str, String>) -> Value {
    if let Some(tok) = aliases.get(raw) {
        Value::text(tok)
    } else if raw.starts_with('$') {
        Value::text(format!("${raw}"))
    } else {
        Value::text(raw)
    }
}

fn format_alias(items: &[memory::handles::SliceItem]) -> Value {
    let mut freq: BTreeMap<&str, usize> = BTreeMap::new();
    for it in items {
        for s in [
            it.handle.as_str(),
            it.key.as_str(),
            it.revision_id.as_str(),
            it.path.as_str(),
            it.sha256.as_str(),
            it.content_base64.as_str(),
        ] {
            *freq.entry(s).or_insert(0) += 1;
        }
        if let Some(content) = it.content.as_deref() {
            *freq.entry(content).or_insert(0) += 1;
        }
    }

    // Select strings whose repeated occurrences yield positive net byte savings.
    let mut candidates: Vec<(usize, &str)> = freq
        .into_iter()
        .filter_map(|(val, count)| {
            if count < 2 || val.len() < 8 {
                return None;
            }
            // Approximate savings: count * (val.len() - 3) minus dictionary entry (val.len() + 8).
            let saved = count.saturating_mul(val.len().saturating_sub(3));
            let cost = val.len().saturating_add(8);
            saved.checked_sub(cost).filter(|&net| net > 0).map(|net| (net, val))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));

    let mut value_to_tok: BTreeMap<&str, String> = BTreeMap::new();
    let mut dict_fields: Vec<(String, Value)> = Vec::with_capacity(candidates.len());
    for (idx, (_, val)) in candidates.into_iter().enumerate() {
        let tok = format!("${}", idx + 1);
        dict_fields.push((tok.clone(), Value::text(val)));
        value_to_tok.insert(val, tok);
    }

    let projected = items
        .iter()
        .map(|it| {
            Value::Object(vec![
                ("handle".into(), encode_alias_str(&it.handle, &value_to_tok)),
                ("offset".into(), Value::Number(it.offset.to_string())),
                ("key".into(), encode_alias_str(&it.key, &value_to_tok)),
                ("revision_id".into(), encode_alias_str(&it.revision_id, &value_to_tok)),
                ("order".into(), Value::Number(it.order.to_string())),
                ("path".into(), encode_alias_str(&it.path, &value_to_tok)),
                ("sha256".into(), encode_alias_str(&it.sha256, &value_to_tok)),
                ("bytes".into(), Value::Number(it.bytes.to_string())),
                ("truncated".into(), Value::Bool(it.truncated)),
                (
                    "content".into(),
                    it.content
                        .as_deref()
                        .map_or(Value::Null, |c| encode_alias_str(c, &value_to_tok)),
                ),
                (
                    "content_base64".into(),
                    encode_alias_str(&it.content_base64, &value_to_tok),
                ),
            ])
        })
        .collect();

    Value::Object(vec![
        ("format".into(), Value::text("alias")),
        ("aliases".into(), Value::Object(dict_fields)),
        ("items".into(), Value::Array(projected)),
    ])
}

/// Project fetched slice items into the requested lossless output format.
pub fn format_slices(items: &[memory::handles::SliceItem], format: FetchFormat) -> Value {
    match format {
        FetchFormat::Json => Value::Object(vec![(
            "items".into(),
            Value::Array(items.iter().map(item_to_object).collect()),
        )]),
        FetchFormat::Table => format_table(items),
        FetchFormat::Alias => format_alias(items),
    }
}

/// Encode an enriched `ProbeResult` (count + token total + offset span + top tag/key histograms).
pub fn probe_result_json(res: &memory::index::ProbeResult) -> Value {
    let top_tags = res
        .top_tags
        .iter()
        .map(|(tag, count)| {
            Value::Object(vec![
                ("tag".into(), Value::text(tag)),
                ("count".into(), Value::Number(count.to_string())),
            ])
        })
        .collect();
    let top_keys = res
        .top_keys
        .iter()
        .map(|(prefix, count)| {
            Value::Object(vec![
                ("prefix".into(), Value::text(prefix)),
                ("count".into(), Value::Number(count.to_string())),
            ])
        })
        .collect();
    Value::Object(vec![
        ("snapshot".into(), Value::text(&res.snapshot)),
        ("tags".into(), Value::Array(res.tags.iter().map(Value::text).collect())),
        ("count".into(), Value::Number(res.count.to_string())),
        ("total_tokens".into(), Value::Number(res.total_tokens.to_string())),
        (
            "min_offset".into(),
            res.min_offset.map_or(Value::Null, |o| Value::Number(o.to_string())),
        ),
        (
            "max_offset".into(),
            res.max_offset.map_or(Value::Null, |o| Value::Number(o.to_string())),
        ),
        ("top_tags".into(), Value::Array(top_tags)),
        ("top_keys".into(), Value::Array(top_keys)),
        (
            "warnings".into(),
            Value::Array(res.warnings.iter().map(|w| Value::text(*w)).collect()),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_format::gojson::encode_line;
    use memory::handles::SliceItem;

    fn as_str(v: &Value) -> &str {
        match v {
            Value::String(s) => s.as_str(),
            other => panic!("expected string, got {other:?}"),
        }
    }

    fn as_opt_str(v: &Value) -> Option<String> {
        match v {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => panic!("expected string or null, got {other:?}"),
        }
    }

    fn as_i64(v: &Value) -> i64 {
        match v {
            Value::Number(n) => n.parse().unwrap(),
            other => panic!("expected number, got {other:?}"),
        }
    }

    fn as_u64(v: &Value) -> u64 {
        match v {
            Value::Number(n) => n.parse().unwrap(),
            other => panic!("expected number, got {other:?}"),
        }
    }

    fn as_bool(v: &Value) -> bool {
        match v {
            Value::Bool(b) => *b,
            other => panic!("expected bool, got {other:?}"),
        }
    }

    fn field<'a>(fields: &'a [(String, Value)], name: &str) -> &'a Value {
        fields.iter().find(|(k, _)| k == name).map(|(_, v)| v).unwrap()
    }

    fn expand_alias_str(raw: &str, aliases: &BTreeMap<String, String>) -> String {
        if let Some(rest) = raw.strip_prefix("$$") {
            format!("${rest}")
        } else if let Some(val) = aliases.get(raw) {
            val.clone()
        } else {
            raw.to_owned()
        }
    }

    fn expand_table(val: &Value) -> Vec<SliceItem> {
        let Value::Object(fields) = val else {
            panic!("expected object");
        };
        assert_eq!(as_str(field(fields, "format")), "table");
        let Value::Array(rows) = field(fields, "rows") else {
            panic!("expected rows array");
        };
        rows.iter()
            .map(|row| {
                let Value::Array(cols) = row else {
                    panic!("expected row array");
                };
                assert_eq!(cols.len(), 11);
                SliceItem {
                    handle: as_str(&cols[0]).to_owned(),
                    offset: as_i64(&cols[1]),
                    key: as_str(&cols[2]).to_owned(),
                    revision_id: as_str(&cols[3]).to_owned(),
                    order: as_u64(&cols[4]),
                    path: as_str(&cols[5]).to_owned(),
                    sha256: as_str(&cols[6]).to_owned(),
                    bytes: as_u64(&cols[7]) as usize,
                    truncated: as_bool(&cols[8]),
                    content: as_opt_str(&cols[9]),
                    content_base64: as_str(&cols[10]).to_owned(),
                }
            })
            .collect()
    }

    fn expand_alias(val: &Value) -> Vec<SliceItem> {
        let Value::Object(fields) = val else {
            panic!("expected object");
        };
        assert_eq!(as_str(field(fields, "format")), "alias");
        let Value::Object(dict) = field(fields, "aliases") else {
            panic!("expected aliases object");
        };
        let aliases: BTreeMap<String, String> = dict.iter().map(|(k, v)| (k.clone(), as_str(v).to_owned())).collect();
        let Value::Array(items) = field(fields, "items") else {
            panic!("expected items array");
        };
        items
            .iter()
            .map(|item| {
                let Value::Object(f) = item else {
                    panic!("expected item object");
                };
                SliceItem {
                    handle: expand_alias_str(as_str(field(f, "handle")), &aliases),
                    offset: as_i64(field(f, "offset")),
                    key: expand_alias_str(as_str(field(f, "key")), &aliases),
                    revision_id: expand_alias_str(as_str(field(f, "revision_id")), &aliases),
                    order: as_u64(field(f, "order")),
                    path: expand_alias_str(as_str(field(f, "path")), &aliases),
                    sha256: expand_alias_str(as_str(field(f, "sha256")), &aliases),
                    bytes: as_u64(field(f, "bytes")) as usize,
                    truncated: as_bool(field(f, "truncated")),
                    content: as_opt_str(field(f, "content")).map(|s| expand_alias_str(&s, &aliases)),
                    content_base64: expand_alias_str(as_str(field(f, "content_base64")), &aliases),
                }
            })
            .collect()
    }

    #[test]
    fn table_and_alias_projections_round_trip_losslessly_and_save_bytes() {
        crate::testing::limit();
        let repeated_sha = "a".repeat(64);
        let repeated_content = "build step completed cleanly across worker pool\n".to_owned();
        let repeated_b64 = "YnVpbGQgc3RlcCBjb21wbGV0ZWQgY2xlYW5seSBhY3Jvc3Mgd29ya2VyIHBvb2wK".to_owned();
        let mut items = Vec::new();
        for i in 0..8i64 {
            items.push(SliceItem {
                handle: format!("mem://{i}/rev-{i}/100"),
                offset: i,
                key: "spill/cargo_test/session-alpha".into(),
                revision_id: format!("rev-{i}"),
                order: 100 + i as u64,
                path: "spill/cargo_test/session-alpha/output.log".into(),
                sha256: repeated_sha.clone(),
                bytes: repeated_content.len(),
                truncated: false,
                content: Some(repeated_content.clone()),
                content_base64: repeated_b64.clone(),
            });
        }
        // Include edge cases: literal "$1" and "$$escaped", non-UTF-8 (content: None),
        // and a repeated 8-byte value (count=2, saved=10 < cost=16) to guard against underflow.
        items.push(SliceItem {
            handle: "mem://8/rev-8/108".into(),
            offset: 8,
            key: "$1".into(),
            revision_id: "$$literal".into(),
            order: 108,
            path: "shortkey".into(),
            sha256: "b".repeat(64),
            bytes: 4,
            truncated: true,
            content: None,
            content_base64: "//7/AA==".into(),
        });
        items.push(SliceItem {
            handle: "mem://9/rev-9/109".into(),
            offset: 9,
            key: "shortkey".into(),
            revision_id: "rev-9".into(),
            order: 109,
            path: "bin/raw2.dat".into(),
            sha256: "c".repeat(64),
            bytes: 4,
            truncated: false,
            content: Some("ok".into()),
            content_base64: "b2s=".into(),
        });

        let json_val = format_slices(&items, FetchFormat::Json);
        let table_val = format_slices(&items, FetchFormat::Table);
        let alias_val = format_slices(&items, FetchFormat::Alias);

        assert_eq!(expand_table(&table_val), items);
        assert_eq!(expand_alias(&alias_val), items);

        let json_bytes = encode_line(&json_val).len();
        let table_bytes = encode_line(&table_val).len();
        let alias_bytes = encode_line(&alias_val).len();
        assert!(
            table_bytes < json_bytes,
            "expected table ({table_bytes}) < json ({json_bytes})"
        );
        assert!(
            alias_bytes < json_bytes,
            "expected alias ({alias_bytes}) < json ({json_bytes})"
        );
    }
}
