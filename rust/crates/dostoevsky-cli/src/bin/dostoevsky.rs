//! Local memory commands. Open the same directory on every invocation to reconcile durable versions.
use dostoevsky_format::gojson::{encode_line, Value};
use dostoevsky_memory as memory;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: dostoevsky mem put ID SHA256 PATH --order N | dostoevsky mem ids [--prefix PREFIX]";

fn run() -> Result<(), String> {
    let directory = env::var_os("DOSTOEVSKY_MEM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".dostoevsky-memory"));
    let args: Vec<_> = env::args_os().skip(1).collect();
    let word = |n: usize| args.get(n).and_then(|arg| arg.to_str());
    if word(0) != Some("mem") {
        return Err(USAGE.into());
    }
    let report = |e: dostoevsky_core::errors::Error| format!("{}: {e}", e.code());
    match word(1) {
        Some("put") if args.len() == 7 && word(5) == Some("--order") => {
            let order = word(6)
                .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|n| n.parse().ok())
                .ok_or("invalid: expected a nonnegative integer order")?;
            let node = memory::open(&directory).map_err(report)?;
            memory::put(
                &node,
                word(2).ok_or("invalid: id must be UTF-8")?,
                word(3).ok_or("invalid: expected SHA-256")?,
                Path::new(&args[4]),
                order,
            )
            .map_err(report)?;
            node.close().map_err(report)
        }
        Some("ids") if args.len() == 2 || (args.len() == 4 && word(2) == Some("--prefix")) => {
            let prefix = if args.len() == 4 {
                word(3).ok_or("invalid: prefix must be UTF-8")?
            } else {
                ""
            };
            let node = memory::open(&directory).map_err(report)?;
            let rows = memory::ids(&node, prefix).map_err(report)?;
            node.close().map_err(report)?;
            let array = Value::Array(
                rows.into_iter()
                    .map(|v| {
                        Value::Object(vec![
                            ("id".into(), Value::text(v.id)),
                            ("order".into(), Value::Number(v.order.to_string())),
                            ("sha256".into(), Value::text(v.sha256)),
                        ])
                    })
                    .collect(),
            );
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(&encode_line(&array))
                .and_then(|()| stdout.flush())
                .map_err(|e| e.to_string())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
