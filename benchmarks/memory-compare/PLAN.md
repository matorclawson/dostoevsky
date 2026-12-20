# dostoevsky-mem comparison: plan (draft, nothing measured)

Status: design only. No comparator has been installed or run for this plan; versions, settings and checksums are filled from vendor sources before a run.

## What exists

- The system under test is `rust/crates/dostoevsky-memory`, driven as `dostoevsky mem ...` (put, put-many, search with `--rank exact|bm25`, reindex, resume, MCP read-only server; see its README and `docs/memory-agent-quickstart.md`).
- `benchmarks/retrieval` already measures dostoevsky-mem against Lucene (Anserini) on BrowseComp-Plus (100,195 documents, 830 queries) with pinned inputs. That is the model for the retrieval suite below.
- DolphinBench (`matorclawson/dolphinbench`, pinned by commit in each receipt) tests whether an agent that uses long-term memory takes the right actions: 3 personas, about 500,000 tokens of history each, 600 tool-using tests, graded on recorded simulated-app calls. Its reference memory providers in `reference/memory` are Mem0, Honcho, Hindsight and Supermemory, plus the agent's built-in memory. Integration is `harness.runner init` and five methods (`identity`, `run_agent`, `freeze`, `verify_checkpoint`, `total_cost_usd`; `docs/DRIVER_CONTRACT.md`).

## Suite A: retrieval (local, no model calls)

Reuse the `benchmarks/retrieval` inputs and scoring (trec_eval) and add comparators at the same BM25 parameters where the comparator allows it:

1. SQLite FTS5 (BM25 ranking), and sqlite-vec for an embedding row if an embedding model is pinned.
2. A vector database (Qdrant or LanceDB), only with a pinned embedding model; the row is labeled embedding versus lexical, since dostoevsky-mem's BM25 is lexical and its README states paraphrase queries are a known limit.
3. Lucene stays as the control from the existing result.

Measured: nDCG@10 and recall@100/1000 against the pinned qrels, index build time, index size, query latency percentiles, peak resident memory including any server process, and cold reopen time. Same host, one system at a time, data on ext4.

## Suite B: DolphinBench (paid model calls)

1. Write a harness for dostoevsky-mem: ingestion writes each dated message to a per-persona store (`mem put-many`, `reindex`), `freeze` records the store's snapshot `N:H` and content hashes, `verify_checkpoint` re-opens the store read-only and compares them, and the agent receives the read-only MCP search and get tools alongside the app tools.
2. Run the same harness and model as a published configuration so the score is comparable. `docs/CANONICAL_EVALUATION.md` lists the published ones: Hermes with Luna, Hermes with MiniMax, and Claude Code with Sonnet, each against Built-In, Mem0, Honcho, Hindsight and Supermemory. The comparison is on task accuracy, total ingestion plus test cost, and median task latency (`docs/methodology.md` section 7), with provider state isolated by run and persona. Ingestion and evaluation must use the same model. The choice among the three is an operator decision (it fixes the paid spend); the Built-In row is the no-extra-memory baseline to include. Grading is fixed by the benchmark (Azure gpt-5.6-sol, medium reasoning, per `docs/DRIVER_CONTRACT.md`), so grading credentials are also needed. Report report cost from `total_cost_usd` including memory processing.
3. Do not change the benchmark's graders, tests or app state. Preserve the conversation, tool calls, model settings, usage and grading evidence with the score, as the benchmark asks.

## Fairness rules

- Same host class per comparison, exact SHAs and checksums in the receipt, no tuning of dostoevsky-mem on the test queries or tests (the existing retrieval folder records its parameter diffs; keep that practice).
- Results that favor a comparator are published with the same prominence.
- A comparator that cannot be run offline (hosted Mem0, Supermemory) is excluded from Suite A and runs only in Suite B with its hosted configuration stated.

## To establish before any run

Budget and model for Suite B (an operator decision), host class and install rules, embedding model for the vector rows, whether DolphinBench results may be submitted upstream under neutral names.

## Candidate versions (read with `gh api` on 20 Dec 2026; nothing downloaded, not verified against vendor checksums)

| Comparator | Latest release read | Published | Notes |
|---|---|---|---|
| SQLite FTS5 | version used by `benchmarks/embedded` (3.54.1 inside modernc.org/sqlite v1.63.0, per `benchmarks/comparison/ENGINES.md`) | n/a | The GitHub tags API returned a mirror's tags (3.45.1), so it is not used as a source. FTS5 availability in the pure-Go build must be confirmed. |
| sqlite-vec | v0.1.9 | 2026-03-31 | Pre-1.0; brute-force vector scan, so it only fits a small-corpus embedding row. |
| Qdrant | v1.20.4 | 2026-12-15 | Server over loopback; needs a pinned embedding model for the corpus. |
| LanceDB | v0.42.1 | 2026-11-30 | Embedded library; same embedding model requirement. |
| Mem0 | DolphinBench reference pins `mem0ai==2.0.20` (`reference/requirements.txt` at dolphinbench 81cb6f8) | | Use that pin for Suite B so the configuration matches the published runs; the GitHub tag `ts-v3.3.1` (TypeScript package) is not what the reference uses. Its hosted-versus-self-hosted setup must still be read from `reference/` before a run. Other reference pins read in `reference/memory/services.py`: Hindsight 0.9.2, Supermemory 0.0.8. |
