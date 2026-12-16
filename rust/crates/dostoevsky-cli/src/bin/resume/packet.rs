use super::Options;
use dostoevsky_format::gojson::{encode_line, parse, Value};
use dostoevsky_memory::catalog::resume::{Finding, ResumeRecords};
use std::{io::Read, path::Path, sync::mpsc, time::Duration};

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn parse_rows(bytes: &[u8]) -> Option<Value> {
    let mut parsed = parse(bytes).ok()?;
    if let Value::Object(fields) = &mut parsed {
        let (_, rows) = fields.iter_mut().rev().find(|(key, _)| key == "rows")?;
        if matches!(rows, Value::Array(_)) {
            return Some(std::mem::replace(rows, Value::Null));
        }
    }
    None
}

const MAIL_LIMIT: u64 = 8 * 1024 * 1024;

fn mail(path: Option<&Path>, deadline: u64) -> Value {
    let empty = || Value::Array(Vec::new());
    let (status, rows) = if let Some(path) = path {
        // Opening a FIFO can block before the first read. The one-shot CLI may
        // exit with the reader still waiting on the caller's pipe.
        let path = path.to_owned();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::fs::File::open(path).and_then(|file| {
                let mut bytes = Vec::new();
                file.take(MAIL_LIMIT + 1).read_to_end(&mut bytes)?;
                Ok(bytes)
            });
            let _ = tx.send(result);
        });
        match rx.recv_timeout(Duration::from_millis(deadline)) {
            Ok(Ok(bytes)) if bytes.len() as u64 <= MAIL_LIMIT => match parse_rows(&bytes) {
                Some(rows) => ("ok", rows),
                None => ("unparsed", empty()),
            },
            Err(mpsc::RecvTimeoutError::Timeout) => ("gap", empty()),
            _ => ("unparsed", empty()),
        }
    } else {
        ("not-requested", empty())
    };
    object([
        ("live", Value::Bool(true)),
        ("status", Value::text(status)),
        ("deadline_ms", Value::Number(deadline.to_string())),
        ("rows", rows),
    ])
}

fn indented(value: &str, out: &mut String) {
    for line in value.split('\n') {
        out.push_str("  ");
        for ch in line.chars() {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                out.extend(ch.escape_default());
            } else {
                out.push(ch);
            }
        }
        out.push('\n');
    }
}

fn text_lines(value: &Value, out: &mut String) {
    // Use a stack because the caller's inbox may contain deeply nested JSON.
    let mut pending = vec![(None, value, false)];
    while let Some((label, value, nested_data)) = pending.pop() {
        if let Some(label) = label {
            if nested_data {
                indented(label, out);
            } else {
                out.push_str(label);
                out.push('\n');
            }
        }
        let nested_data = nested_data || matches!(label, Some("rows" | "fields"));
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                pending.extend(fields.iter().rev().map(|(k, v)| (Some(k.as_str()), v, nested_data)));
            }
            Value::Array(rows) if !rows.is_empty() => {
                pending.extend(rows.iter().rev().map(|v| (None, v, nested_data)));
            }
            Value::String(s) => indented(s, out),
            other => out.push_str(std::str::from_utf8(&encode_line(other)).unwrap()),
        }
    }
}

fn selector_suffix(opts: &Options<'_>) -> String {
    if let Some(domain) = opts.domain {
        // The CLI has already validated this as a memory key component.
        return format!(" --domain {}", domain.to_str().unwrap());
    }
    let Some(store) = opts.store else { return String::new() };
    let bytes = store.as_os_str().as_encoded_bytes();
    if bytes.iter().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(b)) {
        return format!(" --store {}", store.display());
    }
    if let Some(path) = store.to_str().filter(|p| {
        !p.chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    }) {
        return format!(" --store '{}'", path.replace('\'', "'\\''"));
    }
    // ANSI-C quoting keeps control bytes and non-UTF-8 Unix paths on one line.
    use std::fmt::Write;
    let mut suffix = String::from(" --store $'");
    for byte in bytes {
        write!(suffix, "\\{byte:03o}").unwrap();
    }
    suffix.push('\'');
    suffix
}

pub(super) fn render(agent: &str, mut records: ResumeRecords, opts: &Options<'_>) -> Vec<u8> {
    let text = opts.format == Some("text");
    let mut selector = String::new();
    if text {
        selector = selector_suffix(opts);
        for (flag, value) in [("--owner-field", opts.owner_field), ("--plan-genre", opts.plan_genre)] {
            if let Some(value) = value {
                selector.push_str(&format!(" {flag} {value}"));
            }
        }
    }
    let handover = match records.handover {
        Some(h) => {
            let content = match String::from_utf8(h.content) {
                Ok(content) => Value::text(content),
                Err(_) => {
                    records.findings.push(Finding {
                        finding: "handover-not-utf8",
                        key: Some(h.key),
                        doc_id: None,
                        revision_id: Some(h.version.id.clone()),
                    });
                    Value::Null
                }
            };
            object([
                ("revision_id", Value::text(h.version.id)),
                ("path", Value::text(h.path)),
                ("sha256", Value::text(h.version.sha256)),
                ("content", content),
            ])
        }
        None => Value::Null,
    };
    let mut plans = Vec::new();
    let mut claims = Vec::new();
    let mut commands = Vec::new();
    for s in records.plans {
        for c in s.fields.claims {
            claims.push(object([
                ("plan_key", Value::text(&s.key)),
                ("claim", Value::text(c.claim)),
                ("state", Value::text(c.state)),
                (
                    "fields",
                    Value::Object(c.fields.into_iter().map(|(k, v)| (k, Value::text(v))).collect()),
                ),
            ]));
        }
        if text {
            commands.push(format!(
                "dostoevsky mem get {}/{}{selector}\n",
                s.version.id, s.version.order
            ));
        }
        plans.push(object([
            ("key", Value::text(s.key)),
            ("revision_id", Value::text(s.version.id)),
            ("order", Value::Number(s.version.order.to_string())),
            ("path", Value::text(s.path)),
            ("sha256", Value::text(s.version.sha256)),
            ("doc_id", s.doc_id.map_or(Value::Null, Value::text)),
            ("parent", s.fields.parent.map_or(Value::Null, Value::text)),
            ("rev", Value::text(s.fields.rev)),
            ("status", Value::text(s.fields.status)),
            ("your_next", Value::text(s.fields.your_next)),
        ]));
    }
    let mut packet = object([
        ("agent", Value::text(agent)),
        ("snapshot", Value::text(records.snapshot)),
        ("handover", handover),
        ("plans", Value::Array(plans)),
        ("claims", Value::Array(claims)),
        ("mail", mail(opts.mail, opts.deadline_ms.unwrap_or(300))),
        (
            "findings",
            Value::Array(records.findings.iter().map(|f| f.json()).collect()),
        ),
        ("bytes", Value::int(0)),
        (
            "warnings",
            Value::Array(records.warnings.into_iter().map(Value::text).collect()),
        ),
    ]);
    let mut size = 0;
    let mut oversized = false;
    loop {
        let output = if text {
            let mut result = String::new();
            text_lines(&packet, &mut result);
            for command in &commands {
                result.push_str(command);
            }
            result.into_bytes()
        } else {
            encode_line(&packet)
        };
        if output.len() == size {
            return output;
        }
        size = output.len();
        if let Value::Object(fields) = &mut packet {
            for (key, value) in fields {
                if key == "bytes" {
                    *value = Value::Number(size.to_string());
                }
                if key == "warnings" && !oversized && size > 65536 {
                    if let Value::Array(warnings) = value {
                        warnings.push(Value::text("over-size"));
                        oversized = true;
                    }
                }
            }
        }
    }
}
