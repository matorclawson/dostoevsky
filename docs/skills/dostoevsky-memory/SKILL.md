---
name: dostoevsky-memory
description: Query, probe, and fetch durable local memory records via Dostoevsky MCP tools or CLI with minimal context overhead.
---

# Dostoevsky Memory Skill

Use this workflow whenever a workspace has a Dostoevsky memory store configured via MCP (`mem_probe`, `mem_search`, `mem_fetch_slice`, `mem_walk_causal`, `mem_live_head`, `mem_role_manifest`) or the `dostoevsky mem` CLI.

## Rules

1. **Probe before fetching:** Call `mem_probe` first to check `count`, `total_tokens`, offset range, and `top_tags`/`top_keys` so you do not pull more tokens than your context budget allows.
2. **Use multi-query RRF for natural-language questions:** When searching for concepts or paraphrases rather than exact identifiers, call `mem_search` with `queries` (2–5 concise phrasings covering synonyms and exact terms) instead of a single `terms` list. Keep `live_only: true` unless you explicitly need superseded historical revisions.
3. **Request lossless compact projections on multi-record fetches:** Pass `format: "table"` (removes repeated JSON field names) or `format: "alias"` (deduplicates repeated keys, paths, hashes, and payloads with `$1`, `$2`, ... and `$$` escaping for literal `$` prefixes) on `mem_fetch_slice` when fetching multiple offsets.
4. **Respect secret refusal on spill:** `dostoevsky mem spill` defaults to `--on-secret refuse` (exit `2`, store untouched). Never bypass a secret refusal by writing raw secrets directly to the store; either drop the sensitive output or re-run with `--on-secret redact` only when redacted logs are appropriate.
5. **Trace lineage with `mem_walk_causal`:** When a fetched record has `parent_offset`, use `mem_walk_causal` instead of scanning the full store to reconstruct how a decision or failure evolved.
6. **Pin snapshots for multi-step reads:** Pass the `snapshot` token returned by `mem_probe` or `mem_search` into follow-up `mem_search` calls when you need repeatable reads against the same snapshot across concurrent writes.
