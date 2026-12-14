//! Oversized tool-output spill helper (`dostoevsky mem spill`) with deterministic
//! zero-dependency secret scanning (refuse or redact) before writing to the store.
use dostoevsky_core::node::{Context, Node, Partition};
use dostoevsky_format::gojson::Value;
use dostoevsky_format::sha256;
use dostoevsky_memory as memory;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_SPILL_THRESHOLD: usize = 8192;
pub const MAX_SPILL_BYTES: usize = 1_000_000;
const PREVIEW_MAX_BYTES: usize = 240;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecretPolicy {
    #[default]
    Refuse,
    Redact,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretMatch {
    pub start: usize,
    pub end: usize,
    pub rule: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanOutcome {
    pub bytes: Vec<u8>,
    pub matches: Vec<SecretMatch>,
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

fn is_boundary_before(data: &[u8], idx: usize) -> bool {
    idx == 0 || !data[idx - 1].is_ascii_alphanumeric() && data[idx - 1] != b'_'
}

fn scan_prefix_token(data: &[u8], prefix: &[u8], min_rest: usize, rule: &'static str, out: &mut Vec<SecretMatch>) {
    if data.len() < prefix.len() + min_rest {
        return;
    }
    let mut i = 0;
    while i + prefix.len() <= data.len() {
        if &data[i..i + prefix.len()] == prefix && is_boundary_before(data, i) {
            let mut end = i + prefix.len();
            while end < data.len() && is_token_char(data[end]) {
                end += 1;
            }
            if end - (i + prefix.len()) >= min_rest {
                out.push(SecretMatch { start: i, end, rule });
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

fn scan_pem_private_keys(data: &[u8], out: &mut Vec<SecretMatch>) {
    let begin = b"-----BEGIN ";
    let end_prefix = b"-----END ";
    let suffix = b"-----";
    let priv_suffix = b"PRIVATE KEY";
    let mut line_start = 0usize;
    while line_start < data.len() {
        let line_end = data[line_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(data.len(), |rel| line_start + rel);
        let raw_line = data[line_start..line_end]
            .strip_suffix(b"\r")
            .unwrap_or(&data[line_start..line_end]);

        // Single-pass per line: only inspect lines that contain both `-----BEGIN ` and `PRIVATE KEY`.
        let begin_pos = raw_line.windows(begin.len()).position(|w| w == begin);
        if let Some(rel) = begin_pos {
            let hdr_slice = &raw_line[rel..];
            if hdr_slice.windows(priv_suffix.len()).any(|w| w == priv_suffix) {
                let start = line_start + rel;
                let valid_label = hdr_slice
                    .strip_prefix(begin)
                    .and_then(|rest| rest.strip_suffix(suffix))
                    .filter(|label| {
                        label.len() <= 64
                            && label.ends_with(priv_suffix)
                            && label
                                .iter()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b' ' | b'-'))
                    });
                let Some(label) = valid_label else {
                    out.push(SecretMatch {
                        start,
                        end: data.len(),
                        rule: "pem-private-key-truncated",
                    });
                    return;
                };

                let mut expected_end = Vec::with_capacity(end_prefix.len() + label.len() + suffix.len());
                expected_end.extend_from_slice(end_prefix);
                expected_end.extend_from_slice(label);
                expected_end.extend_from_slice(suffix);

                let mut found_end = None;
                let mut pos = if line_end < data.len() {
                    line_end + 1
                } else {
                    data.len()
                };
                while pos < data.len() {
                    let next_nl = data[pos..]
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(data.len(), |r| pos + r);
                    let cur_line = data[pos..next_nl].strip_suffix(b"\r").unwrap_or(&data[pos..next_nl]);
                    if cur_line == expected_end.as_slice() {
                        found_end = Some(next_nl);
                        break;
                    }
                    if cur_line.starts_with(end_prefix) || cur_line.starts_with(begin) {
                        break;
                    }
                    pos = if next_nl < data.len() { next_nl + 1 } else { data.len() };
                }

                match found_end {
                    Some(end) => {
                        out.push(SecretMatch {
                            start,
                            end,
                            rule: "pem-private-key",
                        });
                        line_start = if end < data.len() { end + 1 } else { data.len() };
                        continue;
                    }
                    None => {
                        out.push(SecretMatch {
                            start,
                            end: data.len(),
                            rule: "pem-private-key-truncated",
                        });
                        return;
                    }
                }
            }
        }
        line_start = if line_end < data.len() {
            line_end + 1
        } else {
            data.len()
        };
    }
}

fn scan_aws_access_keys(data: &[u8], out: &mut Vec<SecretMatch>) {
    for prefix in [b"AKIA", b"ASIA"] {
        let mut i = 0;
        while i + 20 <= data.len() {
            if &data[i..i + 4] == prefix
                && is_boundary_before(data, i)
                && data[i + 4..i + 20]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && (i + 20 == data.len() || !data[i + 20].is_ascii_alphanumeric())
            {
                out.push(SecretMatch {
                    start: i,
                    end: i + 20,
                    rule: "aws-access-key",
                });
                i += 20;
                continue;
            }
            i += 1;
        }
    }
}

fn scan_auth_headers(data: &[u8], out: &mut Vec<SecretMatch>) {
    let lower: Vec<u8> = data.iter().map(u8::to_ascii_lowercase).collect();
    for (needle, min_len, rule) in [
        (&b"bearer "[..], 24usize, "bearer-token"),
        (&b"authorization: basic "[..], 16usize, "basic-auth"),
    ] {
        let mut i = 0;
        while i + needle.len() < lower.len() {
            if &lower[i..i + needle.len()] == needle && is_boundary_before(&lower, i) {
                let mut val_start = i + needle.len();
                while val_start < data.len() && data[val_start] == b' ' {
                    val_start += 1;
                }
                let mut end = val_start;
                while end < data.len() && is_token_char(data[end]) {
                    end += 1;
                }
                if end - val_start >= min_len {
                    out.push(SecretMatch {
                        start: val_start,
                        end,
                        rule,
                    });
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
}

fn is_placeholder(val: &[u8]) -> bool {
    let low: Vec<u8> = val.iter().map(u8::to_ascii_lowercase).collect();
    low.starts_with(b"example")
        || low.starts_with(b"placeholder")
        || low.starts_with(b"changeme")
        || low.starts_with(b"redacted")
        || low.starts_with(b"your_")
        || low.starts_with(b"<")
        || low.starts_with(b"${")
        || low.iter().all(|&b| b == b'x' || b == b'*')
}

fn scan_key_value_secrets(data: &[u8], out: &mut Vec<SecretMatch>) {
    let lower: Vec<u8> = data.iter().map(u8::to_ascii_lowercase).collect();
    let keys: &[&[u8]] = &[
        b"api_key",
        b"apikey",
        b"secret_key",
        b"access_token",
        b"auth_token",
        b"client_secret",
        b"password",
    ];
    for &key in keys {
        let mut i = 0;
        while i + key.len() + 2 <= lower.len() {
            if &lower[i..i + key.len()] == key && is_boundary_before(&lower, i) {
                let mut pos = i + key.len();
                while pos < data.len() && matches!(data[pos], b' ' | b'\t' | b'"' | b'\'') {
                    pos += 1;
                }
                if pos < data.len() && matches!(data[pos], b'=' | b':') {
                    pos += 1;
                    while pos < data.len() && matches!(data[pos], b' ' | b'\t' | b'"' | b'\'') {
                        pos += 1;
                    }
                    let val_start = pos;
                    let mut end = val_start;
                    while end < data.len() && is_token_char(data[end]) {
                        end += 1;
                    }
                    let val = &data[val_start..end];
                    if val.len() >= 12 && !is_placeholder(val) {
                        out.push(SecretMatch {
                            start: val_start,
                            end,
                            rule: "credential-assignment",
                        });
                        i = end;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
}

/// Scan `data` for high-confidence secrets, returning sorted non-overlapping spans.
pub fn scan_secrets(data: &[u8]) -> Vec<SecretMatch> {
    let mut matches = Vec::new();
    scan_pem_private_keys(data, &mut matches);
    scan_aws_access_keys(data, &mut matches);
    for (prefix, min_rest, rule) in [
        (&b"ghp_"[..], 20usize, "github-token"),
        (&b"gho_"[..], 20usize, "github-token"),
        (&b"ghu_"[..], 20usize, "github-token"),
        (&b"ghs_"[..], 20usize, "github-token"),
        (&b"ghr_"[..], 20usize, "github-token"),
        (&b"github_pat_"[..], 20usize, "github-token"),
        (&b"sk-ant-"[..], 20usize, "anthropic-key"),
        (&b"sk-"[..], 20usize, "api-secret-key"),
        (&b"sk_live_"[..], 16usize, "stripe-key"),
        (&b"rk_live_"[..], 16usize, "stripe-key"),
        (&b"xoxb-"[..], 16usize, "slack-token"),
        (&b"xoxp-"[..], 16usize, "slack-token"),
        (&b"xoxa-"[..], 16usize, "slack-token"),
        (&b"AIza"[..], 32usize, "google-api-key"),
    ] {
        scan_prefix_token(data, prefix, min_rest, rule, &mut matches);
    }
    scan_auth_headers(data, &mut matches);
    scan_key_value_secrets(data, &mut matches);

    matches.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
    let mut merged: Vec<SecretMatch> = Vec::with_capacity(matches.len());
    for m in matches {
        if let Some(last) = merged.last_mut() {
            if m.start < last.end {
                if m.end > last.end {
                    last.end = m.end;
                }
                continue;
            }
        }
        merged.push(m);
    }
    merged
}

/// Check a complete document draft without changing its bytes or writing to a store.
/// This is a preparation primitive, not a filing command or a guarantee that all secrets are detected.
#[allow(dead_code)]
pub fn check_document_draft(data: &[u8]) -> Result<&[u8], &'static str> {
    memory::document::Document::parse(data).map_err(|_| "invalid document envelope")?;
    if !scan_secrets(data).is_empty() {
        return Err("document contains a detected secret");
    }
    Ok(data)
}

/// Apply `policy` to `data`, refusing on the first match under [`SecretPolicy::Refuse`]
/// or replacing every matched span with `[REDACTED:<rule>]` under [`SecretPolicy::Redact`].
pub fn apply_secret_policy(data: &[u8], policy: SecretPolicy) -> Result<ScanOutcome, String> {
    let matches = scan_secrets(data);
    if matches.is_empty() {
        return Ok(ScanOutcome {
            bytes: data.to_vec(),
            matches,
        });
    }
    match policy {
        SecretPolicy::Refuse => {
            let first = &matches[0];
            Err(format!(
                "secret detected ({}, {} match(es)); refusing to spill (pass --on-secret redact to store redacted output)",
                first.rule,
                matches.len()
            ))
        }
        SecretPolicy::Redact => {
            if matches.iter().any(|m| m.rule == "pem-private-key-truncated") {
                return Err(
                    "secret detected (pem-private-key-truncated): incomplete PEM private key block cannot be safely redacted; refusing to spill"
                        .to_owned(),
                );
            }
            let mut out = Vec::with_capacity(data.len());
            let mut cursor = 0usize;
            for m in &matches {
                out.extend_from_slice(&data[cursor..m.start]);
                out.extend_from_slice(b"[REDACTED:");
                out.extend_from_slice(m.rule.as_bytes());
                out.push(b']');
                cursor = m.end;
            }
            out.extend_from_slice(&data[cursor..]);
            Ok(ScanOutcome { bytes: out, matches })
        }
    }
}

fn build_preview(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut preview = String::new();
    for ch in text.chars() {
        let next = if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        };
        if preview.len() + next.len_utf8() > PREVIEW_MAX_BYTES {
            break;
        }
        preview.push(next);
    }
    preview.trim().to_owned()
}

fn yaml_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn sanitize_component(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push((b as char).to_ascii_lowercase());
            if out.len() >= 48 {
                break;
            }
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() || !memory::valid_component(trimmed) {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub struct SpillRequest<'a> {
    pub tool: &'a str,
    pub session: &'a str,
    pub explicit_key: Option<&'a str>,
    pub threshold: usize,
    pub policy: SecretPolicy,
    pub payload: &'a [u8],
}

/// Spill oversized tool output into `node` after secret scanning and return the compact JSON handle.
pub fn execute_spill(
    store_dir: &Path,
    node: Option<&Arc<Node>>,
    req: &SpillRequest<'_>,
) -> Result<Value, (u8, String)> {
    if req.payload.len() > MAX_SPILL_BYTES {
        return Err((
            2,
            format!("invalid: payload exceeds {MAX_SPILL_BYTES} byte spill limit"),
        ));
    }
    if req.payload.len() <= req.threshold {
        return Ok(Value::Object(vec![
            ("spilled".into(), Value::Bool(false)),
            ("bytes".into(), Value::Number(req.payload.len().to_string())),
            ("threshold".into(), Value::Number(req.threshold.to_string())),
        ]));
    }

    let scanned = apply_secret_policy(req.payload, req.policy).map_err(|msg| (2, format!("invalid: {msg}")))?;
    let key = match req.explicit_key {
        Some(k) => {
            if !memory::valid_key(k) {
                return Err((2, "invalid: key must have three valid path components".into()));
            }
            k.to_owned()
        }
        None => {
            let tool = sanitize_component(req.tool, "tool");
            let session = sanitize_component(req.session, "default");
            format!("spill/{tool}/{session}")
        }
    };

    let tool_tag = sanitize_component(req.tool, "tool");
    let preview = build_preview(&scanned.bytes);
    let summary_yaml = yaml_double_quoted(&preview);
    let mut doc = Vec::with_capacity(scanned.bytes.len() + 256);
    let _ = writeln!(doc, "---");
    let _ = writeln!(doc, "tags: [spill, {tool_tag}]");
    let _ = writeln!(doc, "summary: {summary_yaml}");
    let _ = writeln!(doc, "---");
    doc.extend_from_slice(&scanned.bytes);

    let hash = sha256::hex(&sha256::digest(&doc));
    let now_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let order = (now_nanos / 1_000) as u64;
    let order_val = order.max(1);
    let rev = format!("s{}-{}", order_val, &hash[..8]);
    let id = format!("{key}/{rev}/{hash}");
    let repo_path = format!("{key}/{rev}.log");
    let producer_id = format!("{id}/{order_val}");

    // Validate full document (including frontmatter and any redaction expansion) before opening the store.
    let prepared = memory::PreparedPut::from_bytes(&id, &hash, &doc, order_val, &repo_path)
        .map_err(|e| (2, format!("{}: {e}", e.code())))?;

    let owned_node;
    let target = match node {
        Some(n) => n,
        None => {
            owned_node = memory::open(store_dir).map_err(|e| (3, format!("{}: {e}", e.code())))?;
            &owned_node
        }
    };

    let publish_res = prepared.publish(target).map_err(|e| (3, format!("{}: {e}", e.code())));
    let offset_res = publish_res.and_then(|()| {
        target
            .read_by_id(&Context::background(), &Partition::new("memory", 0), &producer_id)
            .map_err(|e| (3, format!("{}: {e}", e.code())))?
            .map(|r| r.offset)
            .ok_or_else(|| (3, "io: published spill record missing from index".to_owned()))
    });
    if node.is_none() {
        let close_res = target.close().map_err(|e| (3, format!("{}: {e}", e.code())));
        if offset_res.is_ok() {
            close_res?;
        }
    }
    let offset = offset_res?;
    let handle = memory::handles::format_handle(offset, &rev, order_val);

    Ok(Value::Object(vec![
        ("spilled".into(), Value::Bool(true)),
        ("handle".into(), Value::text(&handle)),
        ("offset".into(), Value::Number(offset.to_string())),
        ("key".into(), Value::text(&key)),
        ("revision_id".into(), Value::text(&rev)),
        ("order".into(), Value::Number(order_val.to_string())),
        ("sha256".into(), Value::text(&hash)),
        ("bytes".into(), Value::Number(scanned.bytes.len().to_string())),
        ("redacted".into(), Value::Number(scanned.matches.len().to_string())),
        ("preview".into(), Value::text(&preview)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_draft_is_scanned_without_spill_threshold_or_redaction() {
        crate::testing::limit();
        let clean = b"---\r\nunknown: kept\r\n---\r\nbody";
        let checked = check_document_draft(clean).unwrap();
        assert_eq!(checked, clean);
        assert_eq!(checked.as_ptr(), clean.as_ptr());
        let secret = b"---\ntoken: ghp_1234567890abcdefghij1234567890abcd\n---\nbody";
        assert!(secret.len() < DEFAULT_SPILL_THRESHOLD);
        assert_eq!(check_document_draft(secret), Err("document contains a detected secret"));
        assert_eq!(
            check_document_draft(b"no frontmatter"),
            Err("invalid document envelope")
        );
    }

    #[test]
    fn secret_scanner_refuses_and_redacts_common_secret_shapes() {
        crate::testing::limit();
        let sample = concat!(
            "log line ok\n",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtmp\n-----END RSA PRIVATE KEY-----\n",
            "token ghp_1234567890abcdefghij1234567890abcd end\n",
            "aws AKIAIOSFODNN7EXAMPLE here\n",
            "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload\n",
            "api_key=supersecretvalue987654\n",
        );

        let refused = apply_secret_policy(sample.as_bytes(), SecretPolicy::Refuse);
        assert!(refused.is_err());
        assert!(refused.unwrap_err().contains("secret detected"));

        let redacted = apply_secret_policy(sample.as_bytes(), SecretPolicy::Redact).unwrap();
        assert_eq!(redacted.matches.len(), 5);
        let text = String::from_utf8(redacted.bytes).unwrap();
        assert!(!text.contains("MIIEowIBAAKCAQEAtmp"));
        assert!(!text.contains("ghp_1234567890"));
        assert!(!text.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!text.contains("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9"));
        assert!(!text.contains("supersecretvalue987654"));
        assert!(text.contains("[REDACTED:pem-private-key]"));
        assert!(text.contains("[REDACTED:github-token]"));
        assert!(text.contains("[REDACTED:aws-access-key]"));
        assert!(text.contains("[REDACTED:bearer-token]"));
        assert!(text.contains("[REDACTED:credential-assignment]"));
    }

    #[test]
    fn spill_skips_below_threshold_refuses_secrets_and_round_trips_clean_output() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mem-spill");
        let store = scratch.0.join("store");

        // Below threshold: does not create store.
        let small = execute_spill(
            &store,
            None,
            &SpillRequest {
                tool: "bash",
                session: "s1",
                explicit_key: None,
                threshold: 128,
                policy: SecretPolicy::Refuse,
                payload: b"short output\n",
            },
        )
        .unwrap();
        assert!(dostoevsky_format::gojson::encode_line(&small).starts_with(b"{\"spilled\":false"));
        assert!(!store.exists());

        // Secret under refuse: exit 2 and still does not create store.
        let bad = execute_spill(
            &store,
            None,
            &SpillRequest {
                tool: "bash",
                session: "s1",
                explicit_key: None,
                threshold: 8,
                policy: SecretPolicy::Refuse,
                payload: b"leaked token ghp_1234567890abcdefghij1234567890abcd in output\n",
            },
        );
        assert_eq!(bad.unwrap_err().0, 2);
        assert!(!store.exists());

        // Clean output above threshold: spills and round-trips via fetch_slice.
        let clean = b"build step 1 ok\nbuild step 2 ok\nbuild step 3 ok\n";
        let res = execute_spill(
            &store,
            None,
            &SpillRequest {
                tool: "cargo_test",
                session: "run1",
                explicit_key: None,
                threshold: 16,
                policy: SecretPolicy::Refuse,
                payload: clean,
            },
        )
        .unwrap();
        let json = String::from_utf8(dostoevsky_format::gojson::encode_line(&res)).unwrap();
        assert!(json.contains("\"spilled\":true"), "{json}");
        assert!(json.contains("\"handle\":\"mem://0/"), "{json}");
        assert!(json.contains("\"offset\":0"), "{json}");
        assert!(json.contains("\"redacted\":0"), "{json}");

        let node = memory::open_existing(&store).unwrap().unwrap();
        let slices = memory::handles::fetch_slice(&node, &[0], None).unwrap();
        assert_eq!(slices.len(), 1);
        assert!(slices[0].content.as_deref().unwrap().contains("build step 2 ok"));
        node.close().unwrap();
    }

    #[test]
    fn truncated_pem_fails_closed_under_redact_and_oversize_leaves_store_untouched() {
        crate::testing::limit();
        // Truncated PEM private key (missing END footer) must fail closed even under Redact.
        let truncated = b"prefix\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtmpsecretbody\n";
        let err = apply_secret_policy(truncated, SecretPolicy::Redact).unwrap_err();
        assert!(err.contains("pem-private-key-truncated"), "{err}");

        // Mismatched PEM delimiter labels must also fail closed under Redact.
        let mismatched = b"-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtmp\n-----END EC PRIVATE KEY-----\n";
        let err_mismatch = apply_secret_policy(mismatched, SecretPolicy::Redact).unwrap_err();
        assert!(err_mismatch.contains("pem-private-key-truncated"), "{err_mismatch}");

        // Malformed PEM header with trailing text must fail closed under Redact.
        let malformed =
            b"-----BEGIN RSA PRIVATE KEY----- trailing\nMIIEowIBAAKCAQEAtmp\n-----END RSA PRIVATE KEY-----\n";
        let err_malformed = apply_secret_policy(malformed, SecretPolicy::Redact).unwrap_err();
        assert!(err_malformed.contains("pem-private-key-truncated"), "{err_malformed}");

        // Payload just under MAX_SPILL_BYTES whose YAML frontmatter pushes total > 1_000_000
        // must fail with exit 2 without opening/creating the store.
        let scratch = crate::temp_dir::TempDir::new("mem-spill-oversize");
        let store = scratch.0.join("store");
        let near_cap = vec![b'a'; MAX_SPILL_BYTES - 10];
        let oversize = execute_spill(
            &store,
            None,
            &SpillRequest {
                tool: "bash",
                session: "s1",
                explicit_key: None,
                threshold: 16,
                policy: SecretPolicy::Refuse,
                payload: &near_cap,
            },
        );
        assert_eq!(oversize.unwrap_err().0, 2);
        assert!(!store.exists());

        // YAML summary scalar properly escapes backslashes, quotes, and control chars.
        assert_eq!(yaml_double_quoted("a\\b\"c\x07d"), "\"a\\\\b\\\"c d\"");
    }
}
