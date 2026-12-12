# Dostoevsky Memory Agent Quickstart

Connect any MCP-capable coding agent to a local, crash-safe Dostoevsky memory store with zero external runtime dependencies.

## 1. Build the CLI binary

```sh
cd rust
cargo build --release --locked -p dostoevsky-cli --bin dostoevsky
```

The single native binary is at `rust/target/release/dostoevsky`.

## 2. Configure the read-only stdio MCP server

Point your agent harness's MCP configuration at `dostoevsky mem mcp`:

```json
{
  "mcpServers": {
    "dostoevsky-memory": {
      "command": "/path/to/dostoevsky",
      "args": ["mem", "mcp", "--store", "/path/to/memory-store"]
    }
  }
}
```

When using domain allow-lists instead of `--store`, pass `--domain <NAME> --reader <CALLER>` (with `ZEO_ROOT` set to your root directory).

`dostoevsky mem mcp` is strictly read-only: it never writes to the log and rejects unknown tool arguments with structured JSON-RPC errors.

### Available MCP tools

| Tool | Purpose |
| --- | --- |
| `mem_probe` | Count, `total_tokens`, offset span (`min_offset`, `max_offset`), and top tag/key histograms before fetching payloads. |
| `mem_search` | BM25 or exact search over the verified persistent index. Pass `terms` for a single query, or `queries` (1–8 caller-supplied phrasings) for Reciprocal Rank Fusion (`k=60`). Defaults to `live_only: true` so superseded records are excluded. |
| `mem_fetch_slice` | Fetch exact lossless payload slices by log offset (`content` when valid UTF-8, always `content_base64`). Supports `format: "json" \| "table" \| "alias"`. |
| `mem_walk_causal` | Walk `parent_offset` links backward from an offset to inspect causal lineage. |
| `mem_live_head` | List current live state heads (zero stale superseded records), optionally point-in-time with `as_of`. |
| `mem_role_manifest` | Build a compact bounded pointer manifest for a role or task. |

## 3. Spill oversized tool output safely

Instead of flooding the agent's context window with multi-kilobyte test or build logs, pipe oversized output through `dostoevsky mem spill` (or wire `scripts/hooks/dostoevsky-post-tool-use.sh` as a `PostToolUse` hook):

```sh
cargo test 2>&1 | dostoevsky mem spill \
  --store /path/to/memory-store \
  --tool cargo_test \
  --session run-1 \
  --threshold 8192 \
  --on-secret refuse
```

- Output at or below `--threshold` (default `8192` bytes) is not stored (`{"spilled":false,"bytes":N,"threshold":T}`) and does not create a store.
- Output above `--threshold` is scanned by a deterministic zero-dependency secret scanner before any write:
  - `--on-secret refuse` (default): exits with code `2` without touching the store if a secret is detected.
  - `--on-secret redact`: replaces matched spans with `[REDACTED:<rule>]` and fails closed on incomplete or mismatched PEM private-key blocks.
- Clean output is stored with YAML frontmatter (`tags: [spill, <tool>]`, escaped `summary`) and returns a compact canonical handle (`mem://<offset>/<revision_id>/<order>`) plus a short preview.

## 4. Recommended retrieval loop

1. **Budget first:** Call `mem_probe` with tags (e.g., `["spill"]`) to check `count`, `total_tokens`, `min_offset`/`max_offset`, and `top_tags`/`top_keys`.
2. **Locate records:**
   - For text search across current records, call `mem_search` with `queries: ["exact error phrase", "semantic paraphrase", "component synonym"]` (`live_only: true` by default). Each hit returns document identity (`key`, `revision_id`, `order`, `path`, `sha256`), which can be read directly via `dostoevsky mem get <revision_id>/<order>` (since `revision_id` already includes the key and digest).
   - To obtain log `offset` values for slice fetching or causal walks, call `mem_live_head` (live state heads with `offset`), `mem_role_manifest` (bounded pointer handles with `offset`), `dostoevsky mem intersect` (tag-filtered handle rows with `offset`), or use the `offset` returned directly by `dostoevsky mem spill`.
3. **Fetch compactly by offset:** Pass the collected `offsets` to `mem_fetch_slice` with `format: "table"` (columnar rows without repeated keys) or `format: "alias"` (repeated-string dictionary) for 100% lossless byte reduction.
4. **Trace causality when needed:** Call `mem_walk_causal` from any record `offset` to inspect the prior `parent_offset` steps that led to it.
