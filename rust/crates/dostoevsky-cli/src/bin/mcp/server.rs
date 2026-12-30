//! Read-only stdio MCP (JSON-RPC 2.0) server for local `dostoevsky-memory` stores.
use dostoevsky_core::errors::Kind;
use dostoevsky_core::node::Node;
use dostoevsky_format::gojson::{encode_line, parse, Value};
use dostoevsky_memory as memory;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "dostoevsky-memory";
const SERVER_VERSION: &str = "0.1.0";
const MAX_LINE_BYTES: usize = 1_048_576;
const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_LIMIT: usize = 10_000;
const MAX_FETCH_OFFSETS: usize = 64;
const DEFAULT_FETCH_MAX_BYTES: usize = 65_536;
const MAX_FETCH_BYTES: usize = 1_000_000;
const MAX_FETCH_AGGREGATE_BYTES: usize = 1_048_576;
const MAX_MANIFEST_POINTERS: usize = 100;
const MIN_MANIFEST_BYTES: usize = 256;
const MAX_MANIFEST_BYTES: usize = 65_536;

const ERR_PARSE: i32 = -32700;
const ERR_INVALID_REQUEST: i32 = -32600;
const ERR_METHOD_NOT_FOUND: i32 = -32601;
const ERR_INVALID_PARAMS: i32 = -32602;

pub fn serve_stdio(store_dir: &Path) -> Result<u8, (u8, String)> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    serve(store_dir, &mut reader, &mut writer).map_err(|e| (3, e.to_string()))?;
    Ok(0)
}

pub fn serve<R: BufRead, W: Write>(store_dir: &Path, reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut index_reader = memory::index::IndexReader::new(store_dir);
    let mut buf = Vec::with_capacity(4096);
    loop {
        buf.clear();
        let mut oversized = false;
        let mut read_any = false;
        loop {
            let chunk = reader.fill_buf()?;
            if chunk.is_empty() {
                break;
            }
            read_any = true;
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                let take = &chunk[..pos];
                if !oversized && buf.len() + take.len() <= MAX_LINE_BYTES {
                    buf.extend_from_slice(take);
                } else {
                    oversized = true;
                }
                reader.consume(pos + 1);
                break;
            }
            let len = chunk.len();
            if !oversized && buf.len() + len <= MAX_LINE_BYTES {
                buf.extend_from_slice(chunk);
            } else {
                oversized = true;
            }
            reader.consume(len);
        }
        if !read_any {
            break;
        }
        if oversized {
            write_json(
                writer,
                &jsonrpc_error(Value::Null, ERR_INVALID_REQUEST, "request exceeds 1 MiB limit"),
            )?;
            continue;
        }
        let line = buf.strip_suffix(b"\r").unwrap_or(&buf);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(response) = handle_line(store_dir, &mut index_reader, line) {
            write_json(writer, &response)?;
        }
    }
    Ok(())
}

fn write_json<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let encoded = encode_line(value);
    writer.write_all(&encoded)?;
    writer.flush()
}

fn is_valid_request_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(s) => {
            let digits = s.strip_prefix('-').unwrap_or(s);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

fn handle_line(store_dir: &Path, index_reader: &mut memory::index::IndexReader, line: &[u8]) -> Option<Value> {
    let Ok(val) = parse(line) else {
        return Some(jsonrpc_error(Value::Null, ERR_PARSE, "invalid JSON"));
    };
    let Value::Object(ref fields) = val else {
        return Some(jsonrpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "request must be a JSON object",
        ));
    };
    let id = get_field(fields, "id").cloned();
    let is_notification = id.is_none();
    if let Some(ref present_id) = id {
        if !is_valid_request_id(present_id) {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "id must be a string or integer",
            ));
        }
    }
    let req_id = id.unwrap_or(Value::Null);

    if get_str(fields, "jsonrpc") != Some("2.0") {
        if is_notification {
            return None;
        }
        return Some(jsonrpc_error(req_id, ERR_INVALID_REQUEST, "jsonrpc must be \"2.0\""));
    }
    let Some(method) = get_str(fields, "method") else {
        if is_notification {
            return None;
        }
        return Some(jsonrpc_error(req_id, ERR_INVALID_REQUEST, "missing method"));
    };

    if is_notification {
        // Notifications (such as notifications/initialized) never receive a response.
        return None;
    }

    let params = get_field(fields, "params");
    let response = match method {
        "initialize" => jsonrpc_result(req_id, initialize_result()),
        "ping" => jsonrpc_result(req_id, Value::Object(Vec::new())),
        "tools/list" => jsonrpc_result(req_id, tools_list_result()),
        "tools/call" => handle_tools_call(store_dir, index_reader, req_id, params),
        _ => jsonrpc_error(req_id, ERR_METHOD_NOT_FOUND, &format!("method not found: {method}")),
    };
    Some(response)
}

fn initialize_result() -> Value {
    Value::Object(vec![
        ("protocolVersion".into(), Value::text(PROTOCOL_VERSION)),
        (
            "capabilities".into(),
            Value::Object(vec![("tools".into(), Value::Object(Vec::new()))]),
        ),
        (
            "serverInfo".into(),
            Value::Object(vec![
                ("name".into(), Value::text(SERVER_NAME)),
                ("version".into(), Value::text(SERVER_VERSION)),
            ]),
        ),
    ])
}

fn schema_prop(typ: &str, desc: &str) -> Value {
    Value::Object(vec![
        ("type".into(), Value::text(typ)),
        ("description".into(), Value::text(desc)),
    ])
}

fn schema_string_array_bounded(
    desc: &str,
    min_items: Option<usize>,
    max_items: Option<usize>,
    item_max_len: Option<usize>,
) -> Value {
    let mut item_schema = vec![("type".into(), Value::text("string"))];
    if let Some(max_len) = item_max_len {
        item_schema.push(("maxLength".into(), Value::Number(max_len.to_string())));
    }
    let mut props = vec![
        ("type".into(), Value::text("array")),
        ("items".into(), Value::Object(item_schema)),
        ("description".into(), Value::text(desc)),
    ];
    if let Some(min) = min_items {
        props.push(("minItems".into(), Value::Number(min.to_string())));
    }
    if let Some(max) = max_items {
        props.push(("maxItems".into(), Value::Number(max.to_string())));
    }
    Value::Object(props)
}

fn schema_string_array(desc: &str) -> Value {
    schema_string_array_bounded(desc, None, None, None)
}

fn schema_int_array(desc: &str) -> Value {
    Value::Object(vec![
        ("type".into(), Value::text("array")),
        (
            "items".into(),
            Value::Object(vec![("type".into(), Value::text("integer"))]),
        ),
        ("description".into(), Value::text(desc)),
    ])
}

fn tool_def(name: &str, description: &str, props: Vec<(String, Value)>, required: &[&str]) -> Value {
    let mut schema = vec![
        ("type".into(), Value::text("object")),
        ("properties".into(), Value::Object(props)),
        ("additionalProperties".into(), Value::Bool(false)),
    ];
    if !required.is_empty() {
        schema.push((
            "required".into(),
            Value::Array(required.iter().map(|s| Value::text(*s)).collect()),
        ));
    }
    Value::Object(vec![
        ("name".into(), Value::text(name)),
        ("description".into(), Value::text(description)),
        ("inputSchema".into(), Value::Object(schema)),
    ])
}

fn tool_def_with_one_of(name: &str, description: &str, props: Vec<(String, Value)>, one_of_required: &[&str]) -> Value {
    let one_of = one_of_required
        .iter()
        .map(|req| Value::Object(vec![("required".into(), Value::Array(vec![Value::text(*req)]))]))
        .collect();
    let schema = vec![
        ("type".into(), Value::text("object")),
        ("properties".into(), Value::Object(props)),
        ("additionalProperties".into(), Value::Bool(false)),
        ("oneOf".into(), Value::Array(one_of)),
    ];
    Value::Object(vec![
        ("name".into(), Value::text(name)),
        ("description".into(), Value::text(description)),
        ("inputSchema".into(), Value::Object(schema)),
    ])
}

fn tools_list_result() -> Value {
    let tools = vec![
        tool_def_with_one_of(
            "mem_search",
            "Read-only search over current memory records using the persistent verified index. Pass either terms (single query) or queries (1..=8 caller-supplied phrasings fused by Reciprocal Rank Fusion, k=60, evaluating up to max(200, limit) hits per phrasing so ranking and candidate-pool total are invariant for limit<=200). Defaults to BM25 ranking and live_only=true (excluding superseded records). Each hit carries its log offset; pass it to mem_fetch_slice to read the record.",
            vec![
                (
                    "terms".into(),
                    schema_string_array_bounded(
                        "Non-empty list of search terms (mutually exclusive with queries).",
                        Some(1),
                        None,
                        None,
                    ),
                ),
                (
                    "queries".into(),
                    schema_string_array_bounded(
                        "Optional 1..=8 caller-supplied query phrasings (each <= 1024 bytes) fused via Reciprocal Rank Fusion (mutually exclusive with terms).",
                        Some(1),
                        Some(memory::index::MAX_MULTI_QUERIES),
                        Some(memory::index::MAX_QUERY_PHRASING_BYTES),
                    ),
                ),
                (
                    "rank".into(),
                    schema_prop("string", "Ranking mode: \"bm25\" (default) or \"exact\"."),
                ),
                (
                    "live_only".into(),
                    schema_prop(
                        "boolean",
                        "Exclude superseded state records before scoring (default true).",
                    ),
                ),
                (
                    "key_prefix".into(),
                    schema_prop("string", "Optional whole-component key prefix filter."),
                ),
                (
                    "limit".into(),
                    schema_prop("integer", "Maximum hits to return (1..=10000, default 20)."),
                ),
                (
                    "snapshot".into(),
                    schema_prop("string", "Optional snapshot token N:H for repeatable reads."),
                ),
            ],
            &["terms", "queries"],
        ),
        tool_def(
            "mem_probe",
            "Read-only count, token-budget total, offset span, and top tag/key histograms for memory records matching optional canonical tags and offset range (zero payload reads when answered from the current verified index).",
            vec![
                ("tags".into(), schema_string_array("Optional canonical tags (AND).")),
                (
                    "from_offset".into(),
                    schema_prop("integer", "Optional inclusive lower offset bound."),
                ),
                (
                    "to_offset".into(),
                    schema_prop("integer", "Optional inclusive upper offset bound."),
                ),
            ],
            &[],
        ),
        tool_def(
            "mem_fetch_slice",
            "Read-only fetch of exact lossless payload slices by log offset (returns UTF-8 content when valid and always content_base64; supports lossless format projections json, table, or alias).",
            vec![
                (
                    "offsets".into(),
                    schema_int_array("Non-empty list of 1..=64 nonnegative integer log offsets."),
                ),
                (
                    "max_bytes".into(),
                    schema_prop(
                        "integer",
                        "Optional maximum bytes per slice (1..=1000000, default 65536; aggregate offsets * max_bytes <= 1048576).",
                    ),
                ),
                (
                    "format".into(),
                    Value::Object(vec![
                        ("type".into(), Value::text("string")),
                        (
                            "description".into(),
                            Value::text("Optional lossless projection format: \"json\" (default), \"table\", or \"alias\"."),
                        ),
                        (
                            "enum".into(),
                            Value::Array(vec![Value::text("json"), Value::text("table"), Value::text("alias")]),
                        ),
                    ]),
                ),
            ],
            &["offsets"],
        ),
        tool_def(
            "mem_walk_causal",
            "Read-only walk of parent_offset causal links backward from a starting log offset.",
            vec![
                (
                    "offset".into(),
                    schema_prop("integer", "Starting nonnegative integer log offset."),
                ),
                (
                    "depth".into(),
                    schema_prop("integer", "Maximum parent hops to follow (1..=10000, default 64)."),
                ),
            ],
            &["offset"],
        ),
        tool_def(
            "mem_live_head",
            "Read-only list of current live state heads (zero stale superseded records), optionally filtered by tags, state_prefix, and as_of offset.",
            vec![
                ("tags".into(), schema_string_array("Optional canonical tags (AND).")),
                (
                    "state_prefix".into(),
                    schema_prop("string", "Optional state_key prefix filter."),
                ),
                (
                    "as_of".into(),
                    schema_prop("integer", "Optional inclusive upper offset for point-in-time view."),
                ),
                (
                    "limit".into(),
                    schema_prop("integer", "Maximum rows to return (1..=10000, default 100)."),
                ),
            ],
            &[],
        ),
        tool_def(
            "mem_role_manifest",
            "Read-only budget-bounded role manifest summarizing standing rules, live frontier, and compact handles.",
            vec![
                ("role".into(), schema_prop("string", "Canonical role name.")),
                ("task".into(), schema_prop("string", "Optional task identifier.")),
                (
                    "as_of".into(),
                    schema_prop("integer", "Optional inclusive upper offset for point-in-time view."),
                ),
                (
                    "max_pointers".into(),
                    schema_prop("integer", "Optional maximum handle pointers (1..=100)."),
                ),
                (
                    "max_bytes".into(),
                    schema_prop("integer", "Optional byte budget (256..=65536)."),
                ),
            ],
            &["role"],
        ),
    ];
    Value::Object(vec![("tools".into(), Value::Array(tools))])
}

fn with_store<F>(store_dir: &Path, f: F) -> Result<Value, String>
where
    F: FnOnce(&Arc<Node>) -> Result<Value, String>,
{
    let node = memory::open_existing(store_dir)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("store not found: {}", store_dir.display()))?;
    let outcome = f(&node);
    let close_res = node.close().map_err(|e| e.to_string());
    match (outcome, close_res) {
        (Ok(val), Ok(())) => Ok(val),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err),
    }
}

fn handle_tools_call(
    store_dir: &Path,
    index_reader: &mut memory::index::IndexReader,
    req_id: Value,
    params: Option<&Value>,
) -> Value {
    let Some(Value::Object(ref pfields)) = params else {
        return jsonrpc_error(req_id, ERR_INVALID_PARAMS, "params must be an object");
    };
    let Some(name) = get_str(pfields, "name") else {
        return jsonrpc_error(req_id, ERR_INVALID_PARAMS, "missing tool name");
    };
    let empty_args = Vec::new();
    let args = match get_field(pfields, "arguments") {
        None | Some(Value::Null) => &empty_args,
        Some(Value::Object(ref obj)) => obj,
        Some(_) => return jsonrpc_error(req_id, ERR_INVALID_PARAMS, "arguments must be an object"),
    };

    let outcome = match name {
        "mem_search" => with_store(store_dir, |node| call_mem_search(node, index_reader, args)),
        "mem_probe" => with_store(store_dir, |node| call_mem_probe(node, store_dir, args)),
        "mem_fetch_slice" => with_store(store_dir, |node| call_mem_fetch_slice(node, args)),
        "mem_walk_causal" => with_store(store_dir, |node| call_mem_walk_causal(node, args)),
        "mem_live_head" => with_store(store_dir, |node| call_mem_live_head(node, store_dir, args)),
        "mem_role_manifest" => with_store(store_dir, |node| call_mem_role_manifest(node, store_dir, args)),
        _ => return jsonrpc_error(req_id, ERR_INVALID_PARAMS, &format!("unknown tool: {name}")),
    };

    let result = match outcome {
        Ok(payload) => tool_ok(&payload),
        Err(msg) => tool_err(&msg),
    };
    jsonrpc_result(req_id, result)
}

fn call_mem_search(
    node: &Arc<Node>,
    index_reader: &mut memory::index::IndexReader,
    args: &[(String, Value)],
) -> Result<Value, String> {
    reject_unknown_keys(
        args,
        &[
            "terms",
            "queries",
            "rank",
            "live_only",
            "key_prefix",
            "limit",
            "snapshot",
        ],
    )?;
    let terms = opt_string_array(args, "terms")?;
    let queries = opt_string_array(args, "queries")?;
    if terms.is_some() && queries.is_some() {
        return Err("specify either terms or queries, not both".into());
    }
    if terms.is_none() && queries.is_none() {
        return Err("missing required field: terms or queries".into());
    }

    let rank = match opt_str(args, "rank")? {
        None | Some("bm25") => memory::index::RankMode::Bm25,
        Some("exact") => memory::index::RankMode::Exact,
        Some(_) => return Err("rank must be \"bm25\" or \"exact\"".into()),
    };
    let live_only = opt_bool(args, "live_only")?.unwrap_or(true);
    let key_prefix = opt_str(args, "key_prefix")?.unwrap_or("");
    if !key_prefix.is_empty() && !memory::valid_key_prefix(key_prefix) {
        return Err("key_prefix must be a prefix of whole key components".into());
    }
    let limit = opt_usize(args, "limit", 1, MAX_LIMIT)?.unwrap_or(DEFAULT_SEARCH_LIMIT);
    let pin = match opt_str(args, "snapshot")? {
        Some(tok) => Some(memory::SnapshotPin::parse(tok).map_err(|e| e.to_string())?),
        None => None,
    };
    let opts = memory::index::SearchOptions { rank, live_only };

    let (result, used_rrf) = if let Some(queries) = queries {
        let query_refs: Vec<&str> = queries.iter().map(String::as_str).collect();
        let res = index_reader
            .search_multi_query_rrf(node, &query_refs, pin.as_ref(), key_prefix, limit, opts)
            .map_err(|e| e.to_string())?;
        (res, true)
    } else {
        let terms = terms.unwrap();
        let term_refs: Vec<&str> = terms.iter().map(String::as_str).collect();
        memory::index::parse_query_terms(&term_refs).map_err(|e| e.to_string())?;
        let res = index_reader
            .search_with_options(node, &term_refs, pin.as_ref(), key_prefix, limit, opts)
            .map_err(|e| e.to_string())?;
        (res, false)
    };

    let rows = result
        .results
        .iter()
        .map(|hit| {
            let mut fields = vec![
                ("offset".into(), Value::Number(hit.offset.to_string())),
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
    let mut payload = vec![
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
    ];
    if used_rrf {
        payload.push(("fusion".into(), Value::text("rrf")));
    }
    Ok(Value::Object(payload))
}

fn call_mem_probe(node: &Arc<Node>, store_dir: &Path, args: &[(String, Value)]) -> Result<Value, String> {
    reject_unknown_keys(args, &["tags", "from_offset", "to_offset"])?;
    let tags = opt_string_array(args, "tags")?.unwrap_or_default();
    let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
    memory::handles::parse_query_tags(&tag_refs).map_err(|e| e.to_string())?;
    let from_offset = opt_u64(args, "from_offset")?;
    let to_offset = opt_u64(args, "to_offset")?;
    if from_offset.zip(to_offset).is_some_and(|(lo, hi)| lo > hi) {
        return Err("from_offset exceeds to_offset".into());
    }
    let res = memory::index::probe(node, store_dir, &tag_refs, from_offset, to_offset).map_err(|e| e.to_string())?;
    Ok(crate::projections::probe_result_json(&res))
}

fn call_mem_fetch_slice(node: &Arc<Node>, args: &[(String, Value)]) -> Result<Value, String> {
    reject_unknown_keys(args, &["offsets", "max_bytes", "format"])?;
    let offsets = req_u64_array(args, "offsets")?;
    if offsets.is_empty() || offsets.len() > MAX_FETCH_OFFSETS {
        return Err(format!("offsets count must be in 1..={MAX_FETCH_OFFSETS}"));
    }
    let max_bytes = opt_usize(args, "max_bytes", 1, MAX_FETCH_BYTES)?.unwrap_or(DEFAULT_FETCH_MAX_BYTES);
    if offsets.len().saturating_mul(max_bytes) > MAX_FETCH_AGGREGATE_BYTES {
        return Err(format!(
            "offsets.len() * max_bytes exceeds {MAX_FETCH_AGGREGATE_BYTES} byte aggregate budget"
        ));
    }
    let format = match opt_str(args, "format")? {
        None => crate::projections::FetchFormat::Json,
        Some(raw) => crate::projections::FetchFormat::parse(raw)
            .ok_or_else(|| "format must be \"json\", \"table\", or \"alias\"".to_owned())?,
    };
    let items = memory::handles::fetch_slice(node, &offsets, Some(max_bytes)).map_err(|e| {
        if e.is(Kind::Empty) {
            "not found".to_owned()
        } else {
            e.to_string()
        }
    })?;
    Ok(crate::projections::format_slices(&items, format))
}

fn call_mem_walk_causal(node: &Arc<Node>, args: &[(String, Value)]) -> Result<Value, String> {
    reject_unknown_keys(args, &["offset", "depth"])?;
    let offset = opt_u64(args, "offset")?.ok_or_else(|| "missing required offset".to_owned())?;
    let depth = opt_usize(args, "depth", 1, MAX_LIMIT)?.unwrap_or(64);
    let res = memory::handles::walk_causal(node, offset, depth).map_err(|e| {
        if e.is(Kind::Empty) {
            "not found".to_owned()
        } else {
            e.to_string()
        }
    })?;
    let chain = res.chain.iter().map(memory::state::handle_row_value).collect();
    Ok(Value::Object(vec![
        ("start_offset".into(), Value::Number(res.start_offset.to_string())),
        ("depth".into(), Value::Number(res.depth.to_string())),
        ("integrity".into(), Value::text(res.integrity)),
        ("chain".into(), Value::Array(chain)),
    ]))
}

fn call_mem_live_head(node: &Arc<Node>, store_dir: &Path, args: &[(String, Value)]) -> Result<Value, String> {
    reject_unknown_keys(args, &["tags", "state_prefix", "as_of", "limit"])?;
    let tags = opt_string_array(args, "tags")?.unwrap_or_default();
    let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
    memory::handles::parse_query_tags(&tag_refs).map_err(|e| e.to_string())?;
    let state_prefix = opt_str(args, "state_prefix")?;
    if let Some(p) = state_prefix {
        if memory::handles::normalize_state_key(p).is_none() {
            return Err("invalid state_prefix".into());
        }
    }
    let as_of = opt_u64(args, "as_of")?;
    let limit = opt_usize(args, "limit", 1, MAX_LIMIT)?.unwrap_or(100);
    let res =
        memory::state::live_head(node, store_dir, &tag_refs, state_prefix, as_of, limit).map_err(|e| e.to_string())?;
    let rows = res.results.iter().map(memory::state::handle_row_value).collect();
    Ok(Value::Object(vec![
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
    ]))
}

fn call_mem_role_manifest(node: &Arc<Node>, store_dir: &Path, args: &[(String, Value)]) -> Result<Value, String> {
    reject_unknown_keys(args, &["role", "task", "as_of", "max_pointers", "max_bytes"])?;
    let role = opt_str(args, "role")?.ok_or_else(|| "missing required role".to_owned())?;
    if memory::handles::normalize_tag(role).is_none() {
        return Err("invalid role name".into());
    }
    let task = opt_str(args, "task")?;
    if let Some(t) = task {
        if memory::handles::normalize_tag(t).is_none() {
            return Err("invalid task name".into());
        }
    }
    let as_of = opt_u64(args, "as_of")?;
    let max_pointers =
        opt_usize(args, "max_pointers", 1, MAX_MANIFEST_POINTERS)?.unwrap_or(memory::state::DEFAULT_MANIFEST_POINTERS);
    let max_bytes = opt_usize(args, "max_bytes", MIN_MANIFEST_BYTES, MAX_MANIFEST_BYTES)?
        .unwrap_or(memory::state::DEFAULT_MANIFEST_MAX_BYTES);
    let manifest = memory::state::role_manifest(node, store_dir, role, task, as_of, max_pointers, max_bytes)
        .map_err(|e| e.to_string())?;
    Ok(manifest.to_json_value())
}

fn tool_ok(payload: &Value) -> Value {
    let encoded = encode_line(payload);
    let text = String::from_utf8_lossy(encoded.strip_suffix(b"\n").unwrap_or(&encoded)).into_owned();
    Value::Object(vec![
        (
            "content".into(),
            Value::Array(vec![Value::Object(vec![
                ("type".into(), Value::text("text")),
                ("text".into(), Value::String(text)),
            ])]),
        ),
        ("isError".into(), Value::Bool(false)),
    ])
}

fn tool_err(message: &str) -> Value {
    Value::Object(vec![
        (
            "content".into(),
            Value::Array(vec![Value::Object(vec![
                ("type".into(), Value::text("text")),
                ("text".into(), Value::text(message)),
            ])]),
        ),
        ("isError".into(), Value::Bool(true)),
    ])
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    Value::Object(vec![
        ("jsonrpc".into(), Value::text("2.0")),
        ("id".into(), id),
        ("result".into(), result),
    ])
}

fn jsonrpc_error(id: Value, code: i32, message: &str) -> Value {
    Value::Object(vec![
        ("jsonrpc".into(), Value::text("2.0")),
        ("id".into(), id),
        (
            "error".into(),
            Value::Object(vec![
                ("code".into(), Value::Number(code.to_string())),
                ("message".into(), Value::text(message)),
            ]),
        ),
    ])
}

fn get_field<'a>(fields: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn get_str<'a>(fields: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    match get_field(fields, key) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn reject_unknown_keys(fields: &[(String, Value)], allowed: &[&str]) -> Result<(), String> {
    for (k, _) in fields {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown argument: {k}"));
        }
    }
    Ok(())
}

fn opt_str<'a>(fields: &'a [(String, Value)], key: &str) -> Result<Option<&'a str>, String> {
    match get_field(fields, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn opt_bool(fields: &[(String, Value)], key: &str) -> Result<Option<bool>, String> {
    match get_field(fields, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn parse_u64_num(n: &str) -> Option<u64> {
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse::<u64>().ok()
}

fn opt_u64(fields: &[(String, Value)], key: &str) -> Result<Option<u64>, String> {
    match get_field(fields, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => parse_u64_num(n)
            .map(Some)
            .ok_or_else(|| format!("{key} must be a nonnegative integer")),
        Some(_) => Err(format!("{key} must be a nonnegative integer")),
    }
}

fn opt_usize(fields: &[(String, Value)], key: &str, min: usize, max: usize) -> Result<Option<usize>, String> {
    match opt_u64(fields, key)? {
        None => Ok(None),
        Some(v) => usize::try_from(v)
            .ok()
            .filter(|&n| (min..=max).contains(&n))
            .map(Some)
            .ok_or_else(|| format!("{key} must be in {min}..={max}")),
    }
}

fn opt_string_array(fields: &[(String, Value)], key: &str) -> Result<Option<Vec<String>>, String> {
    match get_field(fields, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(s) => out.push(s.clone()),
                    _ => return Err(format!("{key} must be an array of strings")),
                }
            }
            Ok(Some(out))
        }
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

fn req_u64_array(fields: &[(String, Value)], key: &str) -> Result<Vec<u64>, String> {
    match get_field(fields, key) {
        None | Some(Value::Null) => Err(format!("missing required {key}")),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Number(n) => {
                        out.push(
                            parse_u64_num(n)
                                .ok_or_else(|| format!("{key} must be an array of nonnegative integers"))?,
                        );
                    }
                    _ => return Err(format!("{key} must be an array of nonnegative integers")),
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{key} must be an array of nonnegative integers")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_format::sha256;
    use std::io::Cursor;

    fn put_doc(node: &Arc<Node>, dir: &Path, key: &str, rev: &str, order: u64, body: &[u8]) {
        let hash = sha256::hex(&sha256::digest(body));
        let path = dir.join(format!("{rev}_{order}.md"));
        std::fs::write(&path, body).unwrap();
        let id = format!("{key}/{rev}/{hash}");
        memory::put(node, &id, &hash, &path, order, &format!("docs/{rev}.md")).unwrap();
    }

    fn rpc(store_dir: &Path, lines: &str) -> Vec<Value> {
        let mut input = Cursor::new(lines.as_bytes());
        let mut out = Vec::new();
        serve(store_dir, &mut input, &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| parse(l.as_bytes()).unwrap())
            .collect()
    }

    fn extract_tool_payload(resp: &Value) -> (bool, String) {
        let Value::Object(ref fields) = resp else {
            panic!("expected object");
        };
        let Value::Object(ref res) = get_field(fields, "result").expect("result") else {
            panic!("expected result object");
        };
        let is_err = matches!(get_field(res, "isError"), Some(Value::Bool(true)));
        let Value::Array(ref content) = get_field(res, "content").expect("content") else {
            panic!("expected content array");
        };
        let Value::Object(ref first) = content[0] else {
            panic!("expected first content item");
        };
        let text = get_str(first, "text").unwrap().to_owned();
        (is_err, text)
    }

    #[test]
    fn mcp_search_hit_offset_fetches_the_hit_record() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mcp-search-fetch");
        let store = scratch.0.join("store");
        let docs = scratch.0.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let node = memory::open(&store).unwrap();
        // The wanted record sits between two others, so a fixed offset cannot pass by chance.
        let wanted = "The tundra relay restarts at midnight.\n";
        put_doc(&node, &docs, "ops/notes/first", "r1", 1, b"Unrelated first note.\n");
        put_doc(&node, &docs, "ops/notes/relay", "r2", 2, wanted.as_bytes());
        put_doc(&node, &docs, "ops/notes/last", "r3", 3, b"Unrelated last note.\n");
        node.close().unwrap();

        let payload = |req: String| -> Value {
            let resps = rpc(&store, &req);
            let (err, text) = extract_tool_payload(&resps[0]);
            assert!(!err, "{text}");
            parse(text.as_bytes()).unwrap()
        };
        let first_of = |v: &Value, key: &str| -> Vec<(String, Value)> {
            let Value::Object(ref fields) = v else {
                panic!("expected object");
            };
            let Some(Value::Array(items)) = get_field(fields, key) else {
                panic!("expected {key} array");
            };
            assert_eq!(items.len(), 1);
            let Value::Object(ref item) = items[0] else {
                panic!("expected object in {key}");
            };
            item.clone()
        };

        let found = payload(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_search\",\"arguments\":{\"terms\":[\"tundra\"]}}}\n"
                .to_owned(),
        );
        let hit = first_of(&found, "results");
        let Some(Value::Number(offset)) = get_field(&hit, "offset") else {
            panic!("search hit has no offset");
        };

        let fetched = payload(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_fetch_slice\",\"arguments\":{{\"offsets\":[{offset}]}}}}}}\n"
        ));
        let item = first_of(&fetched, "items");
        assert_eq!(get_str(&item, "content"), Some(wanted));
    }

    #[test]
    fn mcp_initialize_list_and_read_only_tools() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mcp-read-server");
        let store = scratch.0.join("store");
        let docs = scratch.0.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let node = memory::open(&store).unwrap();

        put_doc(
            &node,
            &docs,
            "ops/policy/deploy-v1",
            "r1",
            1,
            b"---\nstate_key: policy/deploy\ntags: [policy, standing-rule, role:ops]\nsummary: old Friday rule\n---\nDeployments are allowed on Fridays.\n",
        );
        put_doc(
            &node,
            &docs,
            "ops/policy/deploy-v2",
            "r2",
            2,
            b"---\nstate_key: policy/deploy\nsupersedes_offset: 0\nparent_offset: 0\ntags: [policy, standing-rule, role:ops]\nsummary: current Friday rule\n---\nDeployments are frozen on Fridays.\n",
        );
        node.close().unwrap();

        let reqs = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_search\",\"arguments\":{\"terms\":[\"deployments\",\"fridays\"]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_search\",\"arguments\":{\"terms\":[\"deployments\",\"fridays\"],\"live_only\":false}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_probe\",\"arguments\":{\"tags\":[\"policy\"]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_fetch_slice\",\"arguments\":{\"offsets\":[1],\"max_bytes\":64}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_walk_causal\",\"arguments\":{\"offset\":1,\"depth\":4}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_live_head\",\"arguments\":{\"state_prefix\":\"policy/\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_role_manifest\",\"arguments\":{\"role\":\"ops\"}}}\n",
        );
        let resps = rpc(&store, reqs);
        // 10 responses (notification produces no response).
        assert_eq!(resps.len(), 10);

        // tools/list returns strictly 6 read-only tools.
        let Value::Object(ref list_fields) = resps[2] else {
            panic!("expected object");
        };
        let Value::Object(ref list_res) = get_field(list_fields, "result").unwrap() else {
            panic!("expected result");
        };
        let Value::Array(ref tools) = get_field(list_res, "tools").unwrap() else {
            panic!("expected tools array");
        };
        let names: Vec<&str> = tools
            .iter()
            .map(|t| match t {
                Value::Object(ref f) => get_str(f, "name").unwrap(),
                _ => panic!("tool not object"),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "mem_search",
                "mem_probe",
                "mem_fetch_slice",
                "mem_walk_causal",
                "mem_live_head",
                "mem_role_manifest",
            ]
        );

        // mem_search defaults to live_only=true: excludes superseded v1.
        let (err, search_live) = extract_tool_payload(&resps[3]);
        assert!(!err, "{search_live}");
        assert!(search_live.contains("ops/policy/deploy-v2"));
        assert!(!search_live.contains("ops/policy/deploy-v1"));
        // The hit names the offset that mem_fetch_slice reads (offset 1 is fetched below).
        assert!(search_live.contains("\"offset\":1,"), "{search_live}");

        // mem_search with live_only=false returns both v1 and v2.
        let (err, search_all) = extract_tool_payload(&resps[4]);
        assert!(!err, "{search_all}");
        assert!(search_all.contains("ops/policy/deploy-v2"));
        assert!(search_all.contains("ops/policy/deploy-v1"));

        // mem_probe count == 2.
        let (err, probe_txt) = extract_tool_payload(&resps[5]);
        assert!(!err, "{probe_txt}");
        assert!(probe_txt.contains("\"count\":2"));

        // mem_fetch_slice returns truncated=true and content_base64.
        let (err, slice_txt) = extract_tool_payload(&resps[6]);
        assert!(!err, "{slice_txt}");
        assert!(slice_txt.contains("\"truncated\":true"));
        assert!(slice_txt.contains("\"content_base64\""));

        // mem_walk_causal returns chain of length 2.
        let (err, walk_txt) = extract_tool_payload(&resps[7]);
        assert!(!err, "{walk_txt}");
        assert!(walk_txt.contains("ops/policy/deploy-v2"));
        assert!(walk_txt.contains("ops/policy/deploy-v1"));

        // mem_live_head returns v2 only, invalidated_count == 1.
        let (err, live_txt) = extract_tool_payload(&resps[8]);
        assert!(!err, "{live_txt}");
        assert!(live_txt.contains("ops/policy/deploy-v2"));
        assert!(!live_txt.contains("ops/policy/deploy-v1"));
        assert!(live_txt.contains("\"invalidated_count\":1"));

        // mem_role_manifest succeeds for role "ops".
        let (err, manifest_txt) = extract_tool_payload(&resps[9]);
        assert!(!err, "{manifest_txt}");
        assert!(manifest_txt.contains("\"role\":\"ops\""));

        // M1: store lock is released between calls so another writer can append while IndexReader persists.
        let writer_node = memory::open(&store).unwrap();
        put_doc(
            &writer_node,
            &docs,
            "ops/policy/deploy-v3",
            "r3",
            3,
            b"---\nstate_key: policy/deploy\nsupersedes_offset: 1\ntags: [policy]\nsummary: emergency hotfix\n---\nEmergency hotfix token HOTFIX_99.\n",
        );
        writer_node.close().unwrap();

        let resps2 = rpc(
            &store,
            "{\"jsonrpc\":\"2.0\",\"id\":\"after-write\",\"method\":\"tools/call\",\"params\":{\"name\":\"mem_search\",\"arguments\":{\"terms\":[\"HOTFIX_99\"]}}}\n",
        );
        let (err, after_txt) = extract_tool_payload(&resps2[0]);
        assert!(!err, "{after_txt}");
        assert!(after_txt.contains("ops/policy/deploy-v3"));
    }

    #[test]
    fn mcp_rejects_unknown_methods_write_tools_bad_ids_and_budget_overruns() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mcp-errors");
        let store = scratch.0.join("store");
        let node = memory::open(&store).unwrap();
        node.close().unwrap();

        let many_offsets = (0..65).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let reqs = format!(
            concat!(
                "{{bad json\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"unknown/method\"}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_put\",\"arguments\":{{}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_fetch_slice\",\"arguments\":{{\"offsets\":[999]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"terms\":[\"ok\"],\"bogus\":1}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"ping\"}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":true,\"method\":\"ping\"}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":1.5,\"method\":\"ping\"}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_fetch_slice\",\"arguments\":{{\"offsets\":[{many}]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_fetch_slice\",\"arguments\":{{\"offsets\":[0,0],\"max_bytes\":600000}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_walk_causal\",\"arguments\":{{\"offset\":0,\"depth\":0}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_role_manifest\",\"arguments\":{{\"role\":\"ops\",\"max_pointers\":101}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_role_manifest\",\"arguments\":{{\"role\":\"ops\",\"max_bytes\":100}}}}}}\n",
            ),
            many = many_offsets,
        );
        let resps = rpc(&store, &reqs);
        assert_eq!(resps.len(), 13);

        // Parse error (-32700)
        assert!(encode_line(&resps[0]).starts_with(b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700"));
        // Method not found (-32601)
        assert!(String::from_utf8(encode_line(&resps[1])).unwrap().contains("-32601"));
        // Unknown (write) tool (-32602)
        assert!(String::from_utf8(encode_line(&resps[2])).unwrap().contains("-32602"));
        // Missing offset returns tool isError=true
        let (is_err, msg) = extract_tool_payload(&resps[3]);
        assert!(is_err);
        assert!(msg.contains("not found"));
        // Unknown argument returns tool isError=true
        let (is_err, msg) = extract_tool_payload(&resps[4]);
        assert!(is_err);
        assert!(msg.contains("unknown argument"));
        // L2: invalid request ids (null, bool, float) return -32600
        for r in &resps[5..8] {
            assert!(String::from_utf8(encode_line(r)).unwrap().contains("-32600"));
        }
        // M2: >64 offsets and aggregate >1 MiB rejected with isError=true
        let (is_err, msg) = extract_tool_payload(&resps[8]);
        assert!(is_err && msg.contains("1..=64"), "{msg}");
        let (is_err, msg) = extract_tool_payload(&resps[9]);
        assert!(is_err && msg.contains("aggregate budget"), "{msg}");
        // L1: core bounds enforced for walk_causal depth and role_manifest max_pointers/max_bytes
        for r in &resps[10..13] {
            let (is_err, _) = extract_tool_payload(r);
            assert!(is_err);
        }
    }

    #[test]
    fn mcp_search_multi_query_rrf_and_validation() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mcp-rrf");
        let store = scratch.0.join("store");
        let node = memory::open(&store).unwrap();
        let p0 = b"---\nstate_key: ops/db\n---\nPostgreSQL connection pool exhausted.\n";
        put_doc(&node, &scratch.0, "ops/db/v1", "rev-1", 1, p0);
        let p1 = b"---\nstate_key: ops/db\nsupersedes_offset: 0\n---\nPostgreSQL connection pool raised to 128 sockets with acquire timeout.\n";
        put_doc(&node, &scratch.0, "ops/db/v2", "rev-2", 2, p1);
        let p2 = b"Redis eviction policy allkeys-lru.\n";
        put_doc(&node, &scratch.0, "ops/cache/redis", "rev-3", 3, p2);
        node.close().unwrap();

        let huge = "x".repeat(1025);
        let reqs = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"tools/list\"}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"queries\":[\"database wait deadline\",\"postgresql connection pool\",\"acquire timeout sockets\"]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"terms\":[\"pool\"],\"queries\":[\"pool\"]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"queries\":[]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"queries\":[\"a\",\"b\",\"c\",\"d\",\"e\",\"f\",\"g\",\"h\",\"i\"]}}}}}}\n",
                "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{{\"name\":\"mem_search\",\"arguments\":{{\"queries\":[\"{huge}\"]}}}}}}\n",
            ),
            huge = huge,
        );
        let resps = rpc(&store, &reqs);
        assert_eq!(resps.len(), 7);

        let list_json = String::from_utf8(encode_line(&resps[0])).unwrap();
        assert!(
            list_json.contains("\"oneOf\":[{\"required\":[\"terms\"]},{\"required\":[\"queries\"]}]"),
            "{list_json}"
        );
        assert!(list_json.contains("\"minItems\":1"), "{list_json}");
        assert!(list_json.contains("\"maxItems\":8"), "{list_json}");

        let (is_err, payload) = extract_tool_payload(&resps[1]);
        assert!(!is_err, "{payload}");
        assert!(payload.contains("\"fusion\":\"rrf\""), "{payload}");
        assert!(payload.contains("\"key\":\"ops/db/v2\""), "{payload}");
        assert!(!payload.contains("\"key\":\"ops/db/v1\""), "stale leak: {payload}");

        for r in &resps[2..7] {
            let (is_err, _) = extract_tool_payload(r);
            assert!(is_err);
        }
    }

    #[test]
    fn mcp_probe_histogram_and_fetch_slice_projections() {
        crate::testing::limit();
        let scratch = crate::temp_dir::TempDir::new("mcp-projections");
        let store = scratch.0.join("store");
        let node = memory::open(&store).unwrap();
        let body = b"---\ntags: [spill, bash]\nsummary: repeated build log\n---\nbuild step passed cleanly across worker pool\n";
        put_doc(&node, &scratch.0, "spill/bash/run1", "rev-1", 1, body);
        put_doc(&node, &scratch.0, "spill/bash/run2", "rev-2", 2, body);
        node.close().unwrap();

        let reqs = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_probe\",\"arguments\":{\"tags\":[\"spill\"]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_fetch_slice\",\"arguments\":{\"offsets\":[0,1],\"format\":\"table\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_fetch_slice\",\"arguments\":{\"offsets\":[0,1],\"format\":\"alias\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"mem_fetch_slice\",\"arguments\":{\"offsets\":[0],\"format\":\"xml\"}}}\n",
        );
        let resps = rpc(&store, reqs);
        assert_eq!(resps.len(), 4);

        let (is_err, probe_payload) = extract_tool_payload(&resps[0]);
        assert!(!is_err, "{probe_payload}");
        assert!(probe_payload.contains("\"count\":2"), "{probe_payload}");
        assert!(probe_payload.contains("\"total_tokens\":"), "{probe_payload}");
        assert!(probe_payload.contains("\"min_offset\":0"), "{probe_payload}");
        assert!(probe_payload.contains("\"max_offset\":1"), "{probe_payload}");
        assert!(probe_payload.contains("\"prefix\":\"spill/bash\""), "{probe_payload}");

        let (is_err, table_payload) = extract_tool_payload(&resps[1]);
        assert!(!is_err, "{table_payload}");
        assert!(table_payload.contains("\"format\":\"table\""), "{table_payload}");
        assert!(table_payload.contains("\"columns\":["), "{table_payload}");
        assert!(table_payload.contains("\"rows\":["), "{table_payload}");

        let (is_err, alias_payload) = extract_tool_payload(&resps[2]);
        assert!(!is_err, "{alias_payload}");
        assert!(alias_payload.contains("\"format\":\"alias\""), "{alias_payload}");
        assert!(alias_payload.contains("\"aliases\":{"), "{alias_payload}");
        assert!(alias_payload.contains("\"$1\":"), "{alias_payload}");

        let (is_err, bad_fmt) = extract_tool_payload(&resps[3]);
        assert!(is_err && bad_fmt.contains("format must be"), "{bad_fmt}");
    }
}
