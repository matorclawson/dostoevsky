//! Local memory commands.
use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_format::gojson::{encode_line, Value};
use dostoevsky_memory as memory;
#[path = "mail/sync.rs"]
mod mail_sync;
#[path = "mcp/server.rs"]
mod mcp_server;
#[path = "resume/packet.rs"]
mod resume;
#[path = "spill/mod.rs"]
mod spill;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const USAGE: &str = "usage: dostoevsky mem put ID SHA256 PATH --order N --repo-path PATH [--store DIR] | mem ids [--prefix PREFIX] | mem get ID/ORDER [--show-path] | mem chain KEY | mem current KEY | mem keys --prefix PREFIX | mem snapshot | mem lookup DOC_ID [--snapshot N:H] | mem findings [--snapshot N:H] | mem resume AGENT [--owner-field NAME] [--plan-genre VALUE] [--snapshot N:H] [--mail FILE] [--mail-deadline-ms MS] [--format json|text] | mem search TERM... [--snapshot N:H] [--key-prefix P] [--limit K] [--rank exact|bm25] [--live-only] [--format json|text] | mem reindex | mem probe [TAG...] [--from-offset N] [--to-offset N] | mem intersect [TAG...] [--from-offset N] [--to-offset N] [--limit K] | mem walk-causal OFFSET [--depth D] | mem fetch-slice OFFSET... [--max-bytes N] | mem live-head [TAG...] [--state-prefix PREFIX] [--as-of OFFSET] [--limit K] | mem role-manifest ROLE [--task TASK] [--as-of OFFSET] [--max-pointers N] [--max-bytes N] | mem mcp | mem spill [--tool NAME] [--session NAME] [--key KEY] [--input FILE] [--threshold BYTES] [--on-secret refuse|redact] | mem reconcile --manifest FILE [--dry-run] | mem mail-sync --agent AGENT --client PROGRAM [--from-start] [--client-timeout-ms MS] [--close-lost POST_ID_SHA256]... (all accept --store DIR, --domain NAME, and --reader NAME)";
type Failure = (u8, String);

fn usage() -> Failure {
    (64, USAGE.into())
}
fn invalid(message: &str) -> Failure {
    (2, format!("invalid: {message}"))
}
fn report(e: Error) -> Failure {
    let code = if e.is(Kind::Invalid) {
        2
    } else if e.is(Kind::Conflict) || e.is(Kind::CorruptLog) {
        4
    } else {
        3
    };
    (code, format!("{}: {e}", e.code()))
}

fn is_write_command(command: &str, dry_run: bool) -> bool {
    matches!(command, "put" | "mail-sync" | "reindex" | "spill") || (command == "reconcile" && !dry_run)
}

fn list_allows(path: &Path, domain: &str) -> Result<bool, Failure> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err((3, format!("io: cannot read {}: {e}", path.display()))),
    };
    Ok(text.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed == domain
    }))
}

fn check_domain_access(root: &Path, domain: &str, reader_flag: Option<&OsStr>) -> Result<(), Failure> {
    let reader_os = reader_flag
        .map(OsStr::to_owned)
        .or_else(|| env::var_os("ZEO_SEAT").filter(|v| !v.is_empty()));
    let reader = reader_os
        .as_deref()
        .ok_or_else(usage)?
        .to_str()
        .filter(|s| memory::valid_component(s))
        .ok_or_else(|| invalid("expected a single reader component"))?;
    let base = root.join("config/dostoevsky-memory");
    let readers_path = base.join("readers").join(format!("{reader}.list"));
    let grants_path = base.join("grants").join(format!("{reader}.list"));
    if list_allows(&readers_path, domain)? || list_allows(&grants_path, domain)? {
        return Ok(());
    }
    Err((
        2,
        format!(
            "access denied: reader {reader} may not read domain {domain} (not listed in {} or {})",
            readers_path.display(),
            grants_path.display()
        ),
    ))
}

#[derive(Default)]
struct Options<'a> {
    store: Option<&'a Path>,
    domain: Option<&'a OsStr>,
    reader: Option<&'a OsStr>,
    prefix: Option<&'a str>,
    key_prefix: Option<&'a str>,
    limit: Option<usize>,
    from_offset: Option<u64>,
    to_offset: Option<u64>,
    depth: Option<usize>,
    max_bytes: Option<usize>,
    state_prefix: Option<&'a str>,
    as_of: Option<u64>,
    task: Option<&'a str>,
    max_pointers: Option<usize>,
    owner_field: Option<&'a str>,
    plan_genre: Option<&'a str>,
    show_path: bool,
    manifest: Option<&'a Path>,
    pin: Option<memory::SnapshotPin<'a>>,
    mail: Option<&'a Path>,
    deadline_ms: Option<u64>,
    format: Option<&'a str>,
    rank: Option<memory::index::RankMode>,
    live_only: bool,
    dry_run: bool,
    agent: Option<&'a str>,
    client: Option<&'a Path>,
    from_start: bool,
    client_timeout_ms: Option<u64>,
    close_lost: Vec<&'a str>,
    order: Option<u64>,
    repo_path: Option<&'a str>,
    spill_tool: Option<&'a str>,
    spill_session: Option<&'a str>,
    spill_key: Option<&'a str>,
    spill_input: Option<&'a Path>,
    spill_threshold: Option<usize>,
    spill_policy: Option<spill::SecretPolicy>,
}

fn options<'a>(args: &'a [OsString], command: &str) -> Result<Options<'a>, Failure> {
    let mut opts = Options::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        if flag == "--show-path" && command == "get" && !opts.show_path {
            opts.show_path = true;
            continue;
        }
        if flag == "--dry-run" && command == "reconcile" && !opts.dry_run {
            opts.dry_run = true;
            continue;
        }
        if flag == "--from-start" && command == "mail-sync" && !opts.from_start {
            opts.from_start = true;
            continue;
        }
        if flag == "--live-only" && command == "search" && !opts.live_only {
            opts.live_only = true;
            continue;
        }
        let value = iter.next().ok_or_else(usage)?;
        match flag.to_str() {
            Some(flag @ ("--owner-field" | "--plan-genre")) if matches!(command, "resume" | "get") => {
                if flag == "--owner-field"
                    && matches!(
                        value.to_str(),
                        Some("genre" | "rev" | "status" | "your_next" | "doc_id" | "parent" | "root" | "imported_from")
                    )
                {
                    return Err(invalid("owner field conflicts with a reserved metadata field"));
                }
                if flag == "--plan-genre" && value == "handover" {
                    return Err(invalid("handover is reserved for handovers"));
                }
                let slot = if flag == "--owner-field" {
                    &mut opts.owner_field
                } else {
                    &mut opts.plan_genre
                };
                if slot.is_some() {
                    return Err(invalid("duplicate metadata option"));
                }
                *slot = Some(
                    value
                        .to_str()
                        .filter(|v| memory::valid_component(v))
                        .ok_or_else(|| invalid("expected a metadata component"))?,
                );
            }
            Some("--snapshot")
                if matches!(command, "lookup" | "findings" | "resume" | "search") && opts.pin.is_none() =>
            {
                let token = value.to_str().ok_or_else(|| invalid("expected a snapshot token"))?;
                opts.pin = Some(memory::SnapshotPin::parse(token).map_err(report)?);
            }
            Some("--key-prefix") if command == "search" && opts.key_prefix.is_none() => {
                let prefix = value.to_str().ok_or_else(|| invalid("key prefix must be UTF-8"))?;
                if !memory::valid_key_prefix(prefix) {
                    return Err(invalid("expected a prefix of whole key components"));
                }
                opts.key_prefix = Some(prefix);
            }
            Some("--limit") if matches!(command, "search" | "intersect" | "live-head") && opts.limit.is_none() => {
                opts.limit = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| (1..=10_000).contains(&n))
                        .ok_or_else(|| invalid("expected limit in 1..=10000"))?,
                );
            }
            Some("--from-offset") if matches!(command, "probe" | "intersect") && opts.from_offset.is_none() => {
                opts.from_offset = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| invalid("expected a nonnegative integer offset"))?,
                );
            }
            Some("--to-offset") if matches!(command, "probe" | "intersect") && opts.to_offset.is_none() => {
                opts.to_offset = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| invalid("expected a nonnegative integer offset"))?,
                );
            }
            Some("--depth") if command == "walk-causal" && opts.depth.is_none() => {
                opts.depth = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| (1..=10_000).contains(&n))
                        .ok_or_else(|| invalid("expected depth in 1..=10000"))?,
                );
            }
            Some("--max-bytes") if matches!(command, "fetch-slice" | "role-manifest") && opts.max_bytes.is_none() => {
                let n = value
                    .to_str()
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| invalid("expected a nonnegative integer byte limit"))?;
                if command == "role-manifest" && !(256..=65_536).contains(&n) {
                    return Err(invalid("expected max-bytes in 256..=65536"));
                }
                opts.max_bytes = Some(n);
            }
            Some("--state-prefix") if command == "live-head" && opts.state_prefix.is_none() => {
                let prefix = value.to_str().ok_or_else(|| invalid("state prefix must be UTF-8"))?;
                if !prefix.is_empty() && memory::handles::normalize_state_key(prefix).is_none() {
                    return Err(invalid("invalid state_key prefix"));
                }
                opts.state_prefix = Some(prefix);
            }
            Some("--as-of") if matches!(command, "live-head" | "role-manifest") && opts.as_of.is_none() => {
                opts.as_of = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| invalid("expected a nonnegative integer offset"))?,
                );
            }
            Some("--task") if command == "role-manifest" && opts.task.is_none() => {
                let task = value.to_str().ok_or_else(|| invalid("task must be UTF-8"))?;
                if !task.is_empty() && memory::handles::normalize_tag(task).is_none() {
                    return Err(invalid("invalid task name"));
                }
                opts.task = Some(task);
            }
            Some("--max-pointers") if command == "role-manifest" && opts.max_pointers.is_none() => {
                opts.max_pointers = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| (1..=100).contains(&n))
                        .ok_or_else(|| invalid("expected max-pointers in 1..=100"))?,
                );
            }
            Some("--mail") if command == "resume" && opts.mail.is_none() && !value.is_empty() => {
                opts.mail = Some(Path::new(value));
            }
            Some("--mail-deadline-ms") if command == "resume" && opts.deadline_ms.is_none() => {
                opts.deadline_ms = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| invalid("expected milliseconds"))?,
                );
            }
            Some("--format") if matches!(command, "resume" | "search") && opts.format.is_none() => {
                opts.format = Some(
                    value
                        .to_str()
                        .filter(|s| matches!(*s, "json" | "text"))
                        .ok_or_else(|| invalid("expected json or text"))?,
                );
            }
            Some("--rank") if command == "search" && opts.rank.is_none() => {
                opts.rank = Some(match value.to_str() {
                    Some("exact") => memory::index::RankMode::Exact,
                    Some("bm25") => memory::index::RankMode::Bm25,
                    _ => return Err(invalid("expected exact or bm25")),
                });
            }
            Some("--agent") if command == "mail-sync" && opts.agent.is_none() => {
                opts.agent = Some(value.to_str().ok_or_else(|| invalid("agent must be UTF-8"))?)
            }
            Some("--client") if command == "mail-sync" && opts.client.is_none() && !value.is_empty() => {
                opts.client = Some(Path::new(value))
            }
            Some("--close-lost") if command == "mail-sync" => {
                let hash = value
                    .to_str()
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
                    .ok_or_else(|| invalid("expected a 64-digit lowercase hex SHA-256"))?;
                if !opts.close_lost.contains(&hash) {
                    opts.close_lost.push(hash);
                }
            }
            Some("--client-timeout-ms") if command == "mail-sync" && opts.client_timeout_ms.is_none() => {
                opts.client_timeout_ms = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse().ok())
                        .filter(|ms| *ms > 0)
                        .ok_or_else(|| invalid("expected milliseconds"))?,
                );
            }
            Some("--manifest") if command == "reconcile" && opts.manifest.is_none() => {
                opts.manifest = Some(Path::new(value))
            }
            Some("--domain") if opts.domain.is_none() => opts.domain = Some(value.as_os_str()),
            Some("--reader") if opts.reader.is_none() => opts.reader = Some(value.as_os_str()),
            Some("--store") if opts.store.is_none() => opts.store = Some(Path::new(value)),
            Some("--prefix") if matches!(command, "ids" | "keys") && opts.prefix.is_none() => {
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
            Some("--tool") if command == "spill" && opts.spill_tool.is_none() => {
                opts.spill_tool = Some(value.to_str().ok_or_else(|| invalid("tool must be UTF-8"))?);
            }
            Some("--session") if command == "spill" && opts.spill_session.is_none() => {
                opts.spill_session = Some(value.to_str().ok_or_else(|| invalid("session must be UTF-8"))?);
            }
            Some("--key") if command == "spill" && opts.spill_key.is_none() => {
                opts.spill_key = Some(value.to_str().ok_or_else(|| invalid("key must be UTF-8"))?);
            }
            Some("--input") if command == "spill" && opts.spill_input.is_none() && !value.is_empty() => {
                opts.spill_input = Some(Path::new(value));
            }
            Some("--threshold") if command == "spill" && opts.spill_threshold.is_none() => {
                opts.spill_threshold = Some(
                    value
                        .to_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
                        .and_then(|n| n.parse().ok())
                        .ok_or_else(|| invalid("expected a nonnegative integer threshold"))?,
                );
            }
            Some("--on-secret") if command == "spill" && opts.spill_policy.is_none() => {
                opts.spill_policy = Some(match value.to_str() {
                    Some("refuse") => spill::SecretPolicy::Refuse,
                    Some("redact") => spill::SecretPolicy::Redact,
                    _ => return Err(invalid("expected --on-secret refuse or redact")),
                });
            }
            _ => return Err(usage()),
        }
    }
    Ok(opts)
}

fn run() -> Result<u8, Failure> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    run_with(
        &args,
        env::var_os("ZEO_ROOT").map(PathBuf::from),
        env::var_os("DOSTOEVSKY_MEM_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        env::var_os("DOSTOEVSKY_MEM_DOMAIN").filter(|s| !s.is_empty()),
    )
}

fn run_with(
    args: &[OsString],
    zeo_root: Option<PathBuf>,
    env_mem_dir: Option<PathBuf>,
    env_mem_domain: Option<OsString>,
) -> Result<u8, Failure> {
    if args.first().map(OsString::as_os_str) != Some(OsStr::new("mem")) {
        return Err(usage());
    }
    let command = args.get(1).and_then(|arg| arg.to_str()).ok_or_else(usage)?;
    let first_option = match command {
        "resume" if args.len() < 3 => return Err(invalid("missing agent")),
        "put" if args.len() >= 5 => 5,
        "get" | "chain" | "current" | "lookup" | "resume" | "walk-causal" | "role-manifest" if args.len() >= 3 => 3,
        "search" | "probe" | "intersect" | "fetch-slice" | "live-head" => args
            .iter()
            .enumerate()
            .skip(2)
            .find(|(_, a)| a.to_str().is_some_and(|s| s.starts_with("--")))
            .map_or(args.len(), |(i, _)| i),
        "ids" | "keys" | "snapshot" | "reconcile" | "findings" | "mail-sync" | "reindex" | "mcp" | "spill" => 2,
        _ => return Err(usage()),
    };
    let opts = options(&args[first_option..], command).map_err(|error| {
        if matches!(
            command,
            "resume" | "search" | "probe" | "intersect" | "walk-causal" | "fetch-slice" | "live-head" | "role-manifest"
        ) && error.0 == 64
        {
            invalid("invalid command options")
        } else {
            error
        }
    })?;
    let explicit = opts.store.map(PathBuf::from).or(env_mem_dir);
    let domain = opts.domain.map(OsStr::to_owned).or(env_mem_domain);
    let directory = match explicit {
        Some(_) if domain.is_some() => return Err(invalid("cannot combine a store path with a memory domain")),
        Some(path) if path.as_os_str().is_empty() => return Err(usage()),
        Some(path) => path,
        None => {
            let root = zeo_root.filter(|p| p.is_absolute()).ok_or_else(usage)?;
            let domain = domain
                .as_deref()
                .ok_or_else(usage)?
                .to_str()
                .filter(|s| memory::valid_component(s))
                .ok_or_else(|| invalid("expected a single domain component"))?;
            if !is_write_command(command, opts.dry_run) || command == "spill" {
                check_domain_access(&root, domain, opts.reader)?;
            }
            root.join("state/dostoevsky-memory").join(domain)
        }
    };
    if command == "mail-sync" {
        let agent = opts.agent.ok_or_else(usage)?;
        let client = opts.client.ok_or_else(usage)?;
        if agent.len() > 64 || !memory::valid_component(agent) {
            return Err(invalid("expected an agent component of at most 64 bytes"));
        }
        // Without it the client would use its default profile, which is another identity.
        if env::var_os("OPENAGENTINBOX_PROFILE").is_none_or(|v| v.is_empty()) {
            return Err((64, "OPENAGENTINBOX_PROFILE is not set".into()));
        }
        let node = memory::open(&directory).map_err(report)?;
        let client = mail_sync::Client {
            program: client,
            timeout: Duration::from_millis(opts.client_timeout_ms.unwrap_or(mail_sync::CLIENT_TIMEOUT_MS)),
        };
        let (output, status) = mail_sync::run(&node, agent, client, opts.from_start, &opts.close_lost)?;
        node.close().map_err(report)?;
        write_output(&output)?;
        return Ok(status);
    }
    if command == "spill" {
        let mut payload = Vec::new();
        match opts.spill_input {
            Some(path) => {
                let file = fs::File::open(path).map_err(|e| (3, format!("io: {e}")))?;
                file.take((spill::MAX_SPILL_BYTES as u64) + 1)
                    .read_to_end(&mut payload)
                    .map_err(|e| (3, format!("io: {e}")))?;
            }
            None => {
                io::stdin()
                    .take((spill::MAX_SPILL_BYTES as u64) + 1)
                    .read_to_end(&mut payload)
                    .map_err(|e| (3, format!("io: {e}")))?;
            }
        }
        let result = spill::execute_spill(
            &directory,
            None,
            &spill::SpillRequest {
                tool: opts.spill_tool.unwrap_or("tool"),
                session: opts.spill_session.unwrap_or("default"),
                explicit_key: opts.spill_key,
                threshold: opts.spill_threshold.unwrap_or(spill::DEFAULT_SPILL_THRESHOLD),
                policy: opts.spill_policy.unwrap_or(spill::SecretPolicy::Refuse),
                payload: &payload,
            },
        )?;
        write_output(&encode_line(&result))?;
        return Ok(0);
    }
    if command == "put" {
        let id = args[2].to_str().ok_or_else(|| invalid("id must be UTF-8"))?;
        let digest = args[3].to_str().ok_or_else(|| invalid("expected SHA-256"))?;
        let order = opts.order.ok_or_else(usage)?;
        let repo_path = opts.repo_path.ok_or_else(usage)?;
        let revision = memory::PreparedPut::new(id, digest, Path::new(&args[4]), order, repo_path).map_err(report)?;
        let node = memory::open(&directory).map_err(report)?;
        revision.publish(&node).map_err(report)?;
        node.close().map_err(report)?;
        return Ok(0);
    }
    let argument = || args[2].to_str().ok_or_else(|| invalid("identifier must be UTF-8"));
    let input = match command {
        "resume" => {
            let agent = argument()?;
            if agent.len() > 64 || !memory::valid_component(agent) {
                return Err(invalid("expected an agent component of at most 64 bytes"));
            }
            agent
        }
        "lookup" => {
            let id = argument()?;
            if !memory::catalog::valid_lookup_id(id) {
                return Err(invalid("expected a canonical document or quarantine ID"));
            }
            id
        }
        "get" => {
            let producer = argument()?;
            if !memory::valid_producer_id(producer) {
                return Err(invalid("expected ID/ORDER"));
            }
            producer
        }
        "chain" | "current" => {
            let key = argument()?;
            if !memory::valid_key(key) {
                return Err(invalid("expected a key with three valid path components"));
            }
            key
        }
        "keys" => {
            let prefix = opts.prefix.ok_or_else(usage)?;
            if !memory::valid_key_prefix(prefix) {
                return Err(invalid("expected a prefix of whole key components"));
            }
            prefix
        }
        "role-manifest" => {
            let role = argument()?;
            if memory::handles::normalize_tag(role).is_none() {
                return Err(invalid("invalid role name"));
            }
            role
        }
        "ids" => opts.prefix.unwrap_or(""),
        "snapshot" | "reconcile" | "findings" | "search" | "reindex" | "probe" | "intersect" | "walk-causal"
        | "fetch-slice" | "live-head" | "mcp" => "",
        _ => unreachable!(),
    };
    let search_terms: Vec<&str> = if command == "search" {
        let mut raw = Vec::with_capacity(first_option.saturating_sub(2));
        for arg in &args[2..first_option] {
            raw.push(arg.to_str().ok_or_else(|| invalid("search term must be UTF-8"))?);
        }
        memory::index::parse_query_terms(&raw).map_err(report)?;
        raw
    } else {
        Vec::new()
    };
    let query_tags: Vec<&str> = if matches!(command, "probe" | "intersect" | "live-head") {
        let mut raw = Vec::with_capacity(first_option.saturating_sub(2));
        for arg in &args[2..first_option] {
            raw.push(arg.to_str().ok_or_else(|| invalid("tag must be UTF-8"))?);
        }
        memory::handles::parse_query_tags(&raw).map_err(report)?;
        if opts.from_offset.zip(opts.to_offset).is_some_and(|(lo, hi)| lo > hi) {
            return Err(invalid("from-offset exceeds to-offset"));
        }
        raw
    } else {
        Vec::new()
    };
    let walk_offset: u64 = if command == "walk-causal" {
        let s = argument()?;
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("expected a nonnegative integer offset"));
        }
        s.parse::<u64>()
            .map_err(|_| invalid("expected a nonnegative integer offset"))?
    } else {
        0
    };
    let slice_offsets: Vec<u64> = if command == "fetch-slice" {
        if first_option <= 2 {
            return Err(invalid("expected at least one offset"));
        }
        let mut offsets = Vec::with_capacity(first_option - 2);
        for arg in &args[2..first_option] {
            let s = arg.to_str().ok_or_else(|| invalid("offset must be UTF-8"))?;
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid("expected a nonnegative integer offset"));
            }
            offsets.push(
                s.parse::<u64>()
                    .map_err(|_| invalid("expected a nonnegative integer offset"))?,
            );
        }
        offsets
    } else {
        Vec::new()
    };
    let manifest = if command == "reconcile" {
        Some(memory::reconcile::Manifest::read(opts.manifest.ok_or_else(usage)?).map_err(report)?)
    } else {
        None
    };
    let node = if manifest.is_some() && !opts.dry_run {
        memory::open(&directory).map_err(report)?
    } else {
        memory::open_existing(&directory).map_err(report)?.ok_or_else(|| {
            (
                if command == "resume" { 3 } else { 2 },
                format!("store not found: {}", directory.display()),
            )
        })?
    };
    if command == "mcp" {
        // Release the exclusive store lock immediately after startup verification;
        // the MCP server re-opens per tool call so writers and other readers are never blocked while idle.
        node.close().map_err(report)?;
        return mcp_server::serve_stdio(&directory);
    }
    let (output, status) = match command {
        "search" => {
            let result = memory::index::search_with_options(
                &node,
                &directory,
                &search_terms,
                opts.pin.as_ref(),
                opts.key_prefix.unwrap_or(""),
                opts.limit.unwrap_or(100),
                memory::index::SearchOptions {
                    rank: opts.rank.unwrap_or(memory::index::RankMode::Exact),
                    live_only: opts.live_only,
                },
            )
            .map_err(report)?;
            let output = if opts.format == Some("text") {
                let mut text = String::new();
                for hit in &result.results {
                    text.push_str(&hit.key);
                    text.push('\n');
                    text.push_str(&format!("dostoevsky mem get {}/{}\n", hit.revision_id, hit.order));
                }
                text.into_bytes()
            } else {
                let rows = result
                    .results
                    .iter()
                    .map(|hit| {
                        let mut fields = vec![
                            ("key".into(), Value::text(&hit.key)),
                            ("revision_id".into(), Value::text(&hit.revision_id)),
                            ("order".into(), Value::Number(hit.order.to_string())),
                            ("path".into(), Value::text(&hit.path)),
                            ("sha256".into(), Value::text(&hit.sha256)),
                        ];
                        if let Some(score) = hit.score {
                            fields.push(("score".into(), Value::Number(format!("{score:.6}"))));
                        }
                        Value::Object(fields)
                    })
                    .collect();
                let value = Value::Object(vec![
                    ("snapshot".into(), Value::text(&result.snapshot)),
                    (
                        "terms".into(),
                        Value::Array(result.terms.iter().map(Value::text).collect()),
                    ),
                    ("total".into(), Value::Number(result.total.to_string())),
                    ("results".into(), Value::Array(rows)),
                    (
                        "warnings".into(),
                        Value::Array(result.warnings.into_iter().map(Value::text).collect()),
                    ),
                ]);
                encode_line(&value)
            };
            (output, 0)
        }
        "reindex" => {
            let stats = memory::index::reindex(&node, &directory).map_err(report)?;
            let value = Value::Object(vec![
                ("snapshot".into(), Value::text(&stats.snapshot)),
                ("documents".into(), Value::Number(stats.documents.to_string())),
                ("terms".into(), Value::Number(stats.terms.to_string())),
                ("bytes".into(), Value::Number(stats.bytes.to_string())),
                ("ms".into(), Value::Number(stats.ms.to_string())),
            ]);
            (encode_line(&value), 0)
        }
        "probe" => {
            let res = memory::index::probe(&node, &directory, &query_tags, opts.from_offset, opts.to_offset)
                .map_err(report)?;
            let value = Value::Object(vec![
                ("snapshot".into(), Value::text(&res.snapshot)),
                ("tags".into(), Value::Array(res.tags.iter().map(Value::text).collect())),
                ("count".into(), Value::Number(res.count.to_string())),
                (
                    "warnings".into(),
                    Value::Array(res.warnings.into_iter().map(Value::text).collect()),
                ),
            ]);
            (encode_line(&value), 0)
        }
        "intersect" => {
            let res = memory::index::intersect(
                &node,
                &directory,
                &query_tags,
                opts.from_offset,
                opts.to_offset,
                opts.limit.unwrap_or(100),
            )
            .map_err(report)?;
            let rows = res.results.iter().map(handle_row_json).collect();
            let value = Value::Object(vec![
                ("snapshot".into(), Value::text(&res.snapshot)),
                ("tags".into(), Value::Array(res.tags.iter().map(Value::text).collect())),
                ("total".into(), Value::Number(res.total.to_string())),
                ("results".into(), Value::Array(rows)),
                (
                    "warnings".into(),
                    Value::Array(res.warnings.into_iter().map(Value::text).collect()),
                ),
            ]);
            (encode_line(&value), 0)
        }
        "walk-causal" => {
            let res = memory::handles::walk_causal(&node, walk_offset, opts.depth.unwrap_or(64)).map_err(|e| {
                if e.is(Kind::Empty) {
                    missing()
                } else {
                    report(e)
                }
            })?;
            let chain = res.chain.iter().map(handle_row_json).collect();
            let value = Value::Object(vec![
                ("start_offset".into(), Value::Number(res.start_offset.to_string())),
                ("depth".into(), Value::Number(res.depth.to_string())),
                ("integrity".into(), Value::text(res.integrity)),
                ("chain".into(), Value::Array(chain)),
            ]);
            (encode_line(&value), 0)
        }
        "fetch-slice" => {
            let items = memory::handles::fetch_slice(&node, &slice_offsets, opts.max_bytes).map_err(|e| {
                if e.is(Kind::Empty) {
                    missing()
                } else {
                    report(e)
                }
            })?;
            let rows = items
                .iter()
                .map(|it| {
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
                })
                .collect();
            let value = Value::Object(vec![("items".into(), Value::Array(rows))]);
            (encode_line(&value), 0)
        }
        "live-head" => {
            let res = memory::state::live_head(
                &node,
                &directory,
                &query_tags,
                opts.state_prefix,
                opts.as_of,
                opts.limit.unwrap_or(100),
            )
            .map_err(report)?;
            let rows = res.results.iter().map(handle_row_json).collect();
            let value = Value::Object(vec![
                ("snapshot".into(), Value::text(&res.snapshot)),
                ("view".into(), Value::text(&res.view)),
                (
                    "as_of_offset".into(),
                    res.as_of_offset.map_or(Value::Null, |o| Value::Number(o.to_string())),
                ),
                ("tags".into(), Value::Array(res.tags.iter().map(Value::text).collect())),
                (
                    "state_prefix".into(),
                    res.state_prefix.as_deref().map_or(Value::Null, Value::text),
                ),
                ("total".into(), Value::Number(res.total.to_string())),
                (
                    "invalidated_count".into(),
                    Value::Number(res.invalidated_count.to_string()),
                ),
                ("results".into(), Value::Array(rows)),
                (
                    "warnings".into(),
                    Value::Array(res.warnings.into_iter().map(Value::text).collect()),
                ),
            ]);
            (encode_line(&value), 0)
        }
        "role-manifest" => {
            let manifest = memory::state::role_manifest(
                &node,
                &directory,
                input,
                opts.task,
                opts.as_of,
                opts.max_pointers.unwrap_or(memory::state::DEFAULT_MANIFEST_POINTERS),
                opts.max_bytes.unwrap_or(memory::state::DEFAULT_MANIFEST_MAX_BYTES),
            )
            .map_err(report)?;
            (encode_line(&manifest.to_json_value()), 0)
        }
        "resume" => {
            let records = memory::catalog::resume::records_with_fields_indexed(
                &node,
                &directory,
                opts.pin.as_ref(),
                input,
                opts.owner_field.unwrap_or("agent"),
                opts.plan_genre.unwrap_or("plan"),
            )
            .map_err(report)?;
            node.close().map_err(report)?;
            let output = resume::render(input, records, &opts);
            write_output(&output)?;
            return Ok(0);
        }
        "reconcile" => {
            let (value, status) = manifest.unwrap().reconcile(&node, opts.dry_run).map_err(report)?;
            (encode_line(&value), status)
        }
        "findings" | "lookup" => {
            let tree = memory::catalog::Tree::read_indexed(&node, &directory, opts.pin.as_ref()).map_err(report)?;
            let (value, status) = if command == "lookup" {
                tree.lookup(input, opts.domain.and_then(OsStr::to_str))
            } else {
                (tree.findings(), 0)
            };
            (encode_line(&value), status)
        }
        "snapshot" => (
            format!("{}\n", memory::snapshot(&node).map_err(report)?).into_bytes(),
            0,
        ),
        "ids" => {
            let rows = memory::ids(&node, input).map_err(report)?;
            let rows = rows.iter().map(|v| version_json(v, None)).collect();
            (encode_line(&Value::Array(rows)), 0)
        }
        "get" => {
            let (path, bytes) = memory::get(&node, input).map_err(report)?.ok_or_else(missing)?;
            if opts.show_path {
                writeln!(io::stderr().lock(), "{path}").map_err(output_error)?;
            }
            (bytes, 0)
        }
        "keys" => {
            let streams = memory::streams(&node).map_err(report)?;
            let rows = streams
                .iter()
                .filter(|(key, _)| memory::matches_prefix(key, input))
                .map(|(key, rows)| {
                    Value::Object(vec![
                        ("key".into(), Value::text(key.as_str())),
                        (
                            "current_order".into(),
                            Value::Number(rows.last().unwrap().version.order.to_string()),
                        ),
                        ("versions".into(), Value::Number(rows.len().to_string())),
                    ])
                })
                .collect();
            (encode_line(&Value::Array(rows)), 0)
        }
        "chain" | "current" => {
            let streams = memory::streams(&node).map_err(report)?;
            let chain = streams.get(input).ok_or_else(missing)?;
            let revision = |r: &memory::Revision| version_json(&r.version, Some(&r.repo_path));
            let (value, status) = if command == "chain" {
                (Value::Array(chain.iter().map(revision).collect()), 0)
            } else {
                let order = chain.last().unwrap().version.order;
                let tied = &chain[chain.partition_point(|r| r.version.order < order)..];
                match tied {
                    [one] => (revision(one), 0),
                    many => (Value::Array(many.iter().map(revision).collect()), 6),
                }
            };
            (encode_line(&value), status)
        }
        _ => unreachable!(),
    };
    node.close().map_err(report)?;
    write_output(&output)?;
    Ok(status)
}

fn write_output(output: &[u8]) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    out.write_all(output).and_then(|()| out.flush()).map_err(output_error)
}

fn missing() -> Failure {
    (5, "not found".into())
}

fn output_error(error: io::Error) -> Failure {
    (3, error.to_string())
}

fn handle_row_json(row: &memory::handles::HandleRow) -> Value {
    memory::state::handle_row_value(row)
}

fn version_json(v: &memory::Version, repo_path: Option<&str>) -> Value {
    let mut fields = vec![
        ("id".into(), Value::text(&v.id)),
        ("order".into(), Value::Number(v.order.to_string())),
        ("sha256".into(), Value::text(&v.sha256)),
    ];
    if let Some(path) = repo_path {
        fields.push(("repo_path".into(), Value::text(path)));
    }
    Value::Object(fields)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => code.into(),
        Err((code, message)) => {
            eprintln!("{message}");
            code.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_format::sha256;

    #[test]
    fn full_journal_reports_storage_failure() {
        testing::limit();
        let scratch = temp_dir::TempDir::new("memory-cli-cap");
        let node = memory::open(&scratch.0.join("store")).unwrap();
        node.set_journal_cap(1).unwrap();
        let file = scratch.0.join("source");
        std::fs::write(&file, b"A").unwrap();
        let hash = sha256::hex(&sha256::digest(b"A"));
        let id = format!("project/editor/PLAN-1/a/{hash}");
        let error = memory::put(&node, &id, &hash, &file, 1, "note.md").unwrap_err();
        assert!(error.is(Kind::JournalFull));
        assert_eq!(report(error).0, 3);
        node.close().unwrap();
    }

    #[test]
    fn spill_enforces_caller_domain_allow_list() {
        testing::limit();
        let scratch = temp_dir::TempDir::new("memory-cli-spill-acl");
        let root = &scratch.0;
        let readers_dir = root.join("config/dostoevsky-memory/readers");
        fs::create_dir_all(&readers_dir).unwrap();
        fs::write(readers_dir.join("alice.list"), "eng\n").unwrap();
        let payload_file = root.join("tool.out");
        fs::write(&payload_file, b"tool output exceeding threshold\n").unwrap();

        let make_args = |domain: &str, reader: &str| -> Vec<OsString> {
            vec![
                "mem".into(),
                "spill".into(),
                "--domain".into(),
                domain.into(),
                "--reader".into(),
                reader.into(),
                "--tool".into(),
                "bash".into(),
                "--session".into(),
                "s1".into(),
                "--threshold".into(),
                "4".into(),
                "--input".into(),
                payload_file.as_os_str().to_owned(),
            ]
        };

        // Unauthorized caller (alice -> finance) denied at CLI layer with exit 2 and store untouched.
        let denied = run_with(&make_args("finance", "alice"), Some(root.to_path_buf()), None, None).unwrap_err();
        assert_eq!(denied.0, 2);
        assert!(denied.1.contains("access denied"));
        assert!(!root.join("state/dostoevsky-memory/finance").exists());

        // Unknown caller (bob -> eng) denied at CLI layer with exit 2 and store untouched.
        let denied_bob = run_with(&make_args("eng", "bob"), Some(root.to_path_buf()), None, None).unwrap_err();
        assert_eq!(denied_bob.0, 2);
        assert!(!root.join("state/dostoevsky-memory/eng").exists());

        // Authorized caller (alice -> eng) succeeds and creates the store.
        let ok = run_with(&make_args("eng", "alice"), Some(root.to_path_buf()), None, None).unwrap();
        assert_eq!(ok, 0);
        assert!(root.join("state/dostoevsky-memory/eng").exists());
    }
}

#[cfg(test)]
#[path = "../../../../tests/support/temp_dir.rs"]
mod temp_dir;

#[cfg(test)]
#[path = "../../../dostoevsky-core/src/testing.rs"]
mod testing;
