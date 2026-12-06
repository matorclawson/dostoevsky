//! Local memory commands.
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_format::gojson::{encode_line, Value};
use dostoevsky_memory as memory;
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: dostoevsky mem put ID SHA256 PATH --order N --repo-path PATH [--store DIR] | dostoevsky mem ids [--prefix PREFIX] [--store DIR] | dostoevsky mem get ID [--store DIR] | dostoevsky mem chain PREFIX [--store DIR]";
type Failure = (u8, String);

fn usage() -> Failure {
    (64, USAGE.into())
}
fn invalid(message: &str) -> Failure {
    (2, format!("invalid: {message}"))
}
fn report(e: Error) -> Failure {
    let code = if e.is(Kind::Invalid) || e.is(Kind::Limit) {
        2
    } else if e.is(Kind::Conflict) || e.is(Kind::CorruptLog) {
        4
    } else {
        3
    };
    (code, format!("{}: {e}", e.code()))
}

#[derive(Default)]
struct Options<'a> {
    store: Option<&'a Path>,
    prefix: Option<&'a str>,
    order: Option<u64>,
    repo_path: Option<&'a str>,
}

fn options(args: &[OsString], command: &str) -> Result<Options<'_>, Failure> {
    let mut opts = Options::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or_else(usage)?;
        match flag.to_str() {
            Some("--store") if opts.store.is_none() => opts.store = Some(Path::new(value)),
            Some("--prefix") if command == "ids" && opts.prefix.is_none() => {
                opts.prefix = Some(value.to_str().ok_or_else(|| invalid("prefix must be UTF-8"))?)
            }
            Some("--repo-path") if command == "put" && opts.repo_path.is_none() => {
                opts.repo_path = Some(value.to_str().ok_or_else(|| invalid("repo path must be UTF-8"))?)
            }
            Some("--order") if command == "put" && opts.order.is_none() => {
                opts.order = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
                        .and_then(|n| n.parse().ok())
                        .ok_or_else(|| invalid("expected a nonnegative integer order"))?,
                );
            }
            _ => return Err(usage()),
        }
    }
    Ok(opts)
}

fn run() -> Result<(), Failure> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().map(OsString::as_os_str) != Some(OsStr::new("mem")) {
        return Err(usage());
    }
    let command = args.get(1).and_then(|a| a.to_str()).ok_or_else(usage)?;
    let start = match command {
        "put" if args.len() >= 5 => 5,
        "ids" => 2,
        "get" | "chain" if args.len() >= 3 => 3,
        _ => return Err(usage()),
    };
    let opts = options(&args[start..], command)?;
    let directory = opts
        .store
        .map(PathBuf::from)
        .or_else(|| env::var_os("DOSTOEVSKY_MEM_DIR").map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(usage)?;
    if command == "put" {
        let id = args[2].to_str().ok_or_else(|| invalid("id must be UTF-8"))?;
        let digest = args[3].to_str().ok_or_else(|| invalid("expected SHA-256"))?;
        let order = opts.order.ok_or_else(usage)?;
        if !(1..=memory::MAX_ORDER).contains(&order) {
            return Err(invalid("order outside 1..=9007199254740991"));
        }
        let repo_path = opts.repo_path.ok_or_else(usage)?;
        let node = memory::open(&directory).map_err(report)?;
        memory::put(&node, id, digest, Path::new(&args[4]), order, repo_path).map_err(report)?;
        return node.close().map_err(report);
    }
    let node = memory::open(&directory).map_err(report)?;
    if command == "get" {
        let id = args[2].to_str().ok_or_else(|| invalid("id must be UTF-8"))?;
        let bytes = memory::get(&node, id).map_err(report)?;
        node.close().map_err(report)?;
        let bytes = bytes.ok_or_else(|| (3, format!("memory id not found: {id}")))?;
        let mut out = io::stdout().lock();
        return out
            .write_all(&bytes)
            .and_then(|()| out.flush())
            .map_err(|e| (3, e.to_string()));
    }
    let rows = if command == "chain" {
        memory::chain(&node, args[2].to_str().ok_or_else(|| invalid("prefix must be UTF-8"))?)
    } else {
        memory::ids(&node, opts.prefix.unwrap_or(""))
    }
    .map_err(report)?;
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
    let mut out = io::stdout().lock();
    out.write_all(&encode_line(&array))
        .and_then(|()| out.flush())
        .map_err(|e| (3, e.to_string()))
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("{message}");
            code.into()
        }
    }
}
