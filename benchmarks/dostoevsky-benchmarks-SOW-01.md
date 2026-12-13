# dostoevsky-benchmarks SOW-01 — comparisons

Revision t, 13 December 2026. Owner: dostoevsky-benchmarks. This is the first SOW record found in the seat's own checkout; the initial mandate and comparison plan are in `COMPARISON-PLAN-20261213.md` (commit bcea8b3). No earlier seat-specific SOW was found in the available local project checkout. Worktree base: upstream `7cebc740943fd83b148adf26af825fb258cbdd98`.

Done when reproducible same-host comparisons, pinned dependencies and datasets, default and tuned settings, complete raw results, scripts and exact-head gate receipt are published and independently reviewed; retrieval reports relevance recall@k, latency p50/p99, throughput, memory and disk; streaming reports produce/consume throughput and end-to-end p50/p99/p999 with matched proven durability. Results do not support unmeasured claims.

## Revision t: Chroma HTTP server smoke

Extended `retrieval-comparison/chroma_embedded.py` with a dedicated HTTP client/server path and added `chroma_http_smoke_eng_uk.sh`. On ENG-UK under `dt host-lock` the hash-locked Chroma 1.5.9 wheel launched a fresh local server; the adapter ingested and read back three vectors and returned the expected top ID for two queries. The first attempt rejected the server's `1.0.0` version response; [Chroma 1.5.9 source](https://github.com/chroma-core/chroma/blob/1.5.9/rust/frontend/src/server.rs) hardcodes that response, so it is now recorded as a compatibility response, not proof of identity. The CLI separately reports 1.4.4. The successful server's installed Rust binding SHA-256 is `e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a`; the receipt SHA-256 is `90deb3ca37162891f285bb6c998bb44e464a152cd8c1cc3a36901209d5dee9b0`. Failed and successful artifacts are in `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-chroma-http-20261213-01` and `...-02`; final free space was 138 GiB. This is a small correctness smoke, and server identity must be established separately from the endpoint for any benchmark. Next pin remaining environments and model, generate common vectors and validate real inputs; advance streaming and obtain the exact-head gate and reviews.

## Revision s: hash-lock embedded Chroma dependencies

Generated `retrieval-comparison/chroma-eng-uk-requirements.lock` from the 84 exact package versions in the successful prior Chroma smoke, including SHA-256 hashes for available distribution artifacts. On ENG-UK under `dt host-lock`, a fresh CPython 3.12.13 Darwin arm64 environment installed binary wheels with hash enforcement and replayed the Chroma correctness smoke; its installed package inventory exactly matched the prior run. Lock SHA-256 is `5804e605925f563fcfab5ff703be7552a55b82d9c4baf8406561a72ad1c4ed0d`; raw environment and receipt are in `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01`, receipt SHA-256 `10df9f28af31576179ffeb9e21464a8f963d7ec70007fa0e1e9adb364544191a`. The final disk check reported 139 GiB free. The lock permits multiple hashed distributions per package and covers this embedded smoke environment, not the Python interpreter artifact, a Chroma server deployment, the embedding model or Qdrant image. Next pin those remaining environments and model, generate common vectors and test real inputs; advance streaming and obtain the exact-head gate and reviews.

## Revision r: freeze SciFact inputs

Prepared BEIR SciFact test inputs twice on ENG-UK under `dt host-lock` with `retrieval-comparison/scifact_prepare_eng_uk.sh`. The downloaded archive matched BEIR's published MD5 `5f7d1de60b170fc8027bb7898e2efca1` and SHA-256 `536e14446a0ba56ed1398ab1055f39fe852686ecad24a6306c80c490fa8e0165`; replay matched all four canonical output hashes embedded in the script. Validation found 5,183 documents, 300 test queries and 339 judgments, with all query and document references valid and each query positively judged. Artifacts and source hashes are in `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-scifact-20261213-01` and `...-02`; the first run left 139 GiB free. Source: [BEIR dataset list](https://github.com/beir-cellar/beir/wiki/Datasets-available/2b0814595afb2b4ed1aa5fc76c04ca5e1eb142e9); the [SciFact upstream license](https://github.com/allenai/scifact/blob/master/LICENSE.md) identifies CC BY 4.0 claims and ODC-By 1.0 abstracts. Confirm redistribution and attribution for the BEIR-derived files before publication; the data is not checked into the repo. This freezes one dataset, not the model, embeddings or other datasets. Next pin complete environments and model, prepare identical vectors, validate real data on engines, and advance streaming; exact-head gate and reviews remain open.

## Revision q: real query and scoring smoke

Extended `retrieval-comparison/dost_smoke_eng_uk.sh` to query the fresh store with the real CLI, convert exact engine keys to canonical IDs and score a two-query, three-document judged fixture. The run on ENG-UK under `dt host-lock` used the source snapshot at `77aaacf` and completed both full-depth queries; fixture recall was checked as 1.0. Inputs, build, store, JSONL query receipt, ranked run and score are retained at `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-query-smoke-20261213-01`; their respective query receipt, run and score SHA-256 values are `ebeafcf053878d3b7d4f77334934832dc1d5b9623780c239b17367d0f6f4e39d`, `a02225248c8f7224cc9577a8905f526dd5bb2debd30f61f88855dc9a41e22252` and `d5b2d4d3489ebb5e9f978963677cec736f4e42f672dbf24fd9dd2a404a1f3985`. Disk afterward reported 139 GiB free. This is a small correctness smoke with one CLI process per query, not a performance or relevance comparison. Next pin complete environments and common data, validate production-sized inputs and advance streaming; exact-head gate and reviews remain open.

## Revision p: real Dostoevsky ingest smoke

Built the CLI from source snapshot `1d8b41d3b648fd2e4e4ac0a23900f6be71210fdc` with locked dependencies and Rust 1.97.0 on ENG-UK under `dt host-lock`. `retrieval-comparison/dost_smoke_eng_uk.sh` prepared three documents, ingested them into a fresh dedicated store and verified the complete ID and key listings and every stored byte. The debug binary SHA-256 is `46ec8f70a682f75f722ec3bbbdb96cee31291fc667e8f2a9a86766d2caaea073`; raw build, inputs, store and receipts are in `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-dost-smoke-20261213-01`, with verification receipt SHA-256 `f585c54e9cd6a9a34fe87502142d31ec317d34cfd77d36fd0e406c38d9232c69`. Disk afterward reported 139 GiB available. This validates a small fixture only, not production-sized ingest or performance. Next establish fully pinned environments and common data, exercise real query/scoring paths, and advance streaming workload; exact-head gate and reviews remain open.

## Revision o: embedded Chroma adapter

Added `retrieval-comparison/chroma_embedded.py` and a host smoke script. On ENG-UK under `dt host-lock`, a fresh Chroma 1.5.9 persistent cosine collection ingested three fixture vectors, read all IDs and vectors back, and returned the expected top ID for both queries. The first run failed because Chroma rejected tuples; it was corrected to pass lists. Failure and success artifacts are respectively in `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-chroma-smoke-20261213-01` and `...-02`; successful receipt SHA-256 `994eefac8dc4a95a63ee587ecb16b36e1546655507f040035558bd5b598f7adc`, package inventory `347881dd94d9bdccce0b7a6d9bc4de031cfffde537ce58ee4e3c351f521d8d76`. The final disk check reported 140 GiB free. This tests embedded Chroma, while the Qdrant smoke uses HTTP; their timings are not a comparable benchmark. Transitive dependencies were inventoried, not hash-locked; production-sized runs, failure coverage and dependency provenance remain open. Next validate Dostoevsky ingest on ENG-UK, pin complete environments, and advance streaming workload; exact-head gate and reviews remain open.

## Revision n: real Qdrant smoke

Ran `retrieval-comparison/qdrant_smoke_eng_uk.sh` on ENG-UK under `dt host-lock`, after checking the 50 GiB floor. The official Qdrant 1.20.3 Apple Silicon release archive matched SHA-256 `aa68b0cfeb32a042b12af06de72f30c550e3407c851156693b0edd64b9db9729`; the server reported commit `0e7061a7ad2e0660ca7507ad154eb2e95e6f51c6`. In a fresh dedicated collection the adapter ingested and scrolled all three two-dimensional fixture vectors and both queries returned the expected top ID. Raw inputs, server log, run and receipts are at ENG-UK `/Users/Shared/zeo/jobs/dostoevsky-benchmarks-qdrant-smoke-20261213-0638`; ingest receipt SHA-256 `6f72e6f36b17c0b3da2a8e421c7e1124af139a696b8d3f63b4f556765aea5c58`, query receipt `a4ef987b0e2b17d44b5315c44e35b5e0a8aeda675a70e30aa6b91feda1d832f1`. Disk afterward reported 144 GiB available. This is a tiny correctness smoke, not a benchmark, image pin or production-sized validation. Next implement and verify Chroma, validate Dostoevsky ingest on ENG-UK, and advance the streaming workload; exact-head gate and reviews remain open.

## Revision m: Qdrant ingest and verification

Added `retrieval-comparison/qdrant_ingest.py` for a fresh dedicated Qdrant 1.20.3 cosine collection, deterministic IDs, batched upserts and full stored ID/vector verification with a failure receipt. Synthetic HTTP mock checked successful verification, receipt overwrite refusal and missing-point failure. No real Qdrant engine or benchmark ran; dedicated ownership, image digest and target validation remain necessary. Next test on the pinned engine and implement Chroma; continue streaming workload.

## Revision l: Qdrant query adapter

Added `retrieval-comparison/qdrant_queries.py`, targeting Qdrant 1.20.3's documented HTTP query API with a version check, canonical payload IDs, sequential persistent connection, query timings and hashed receipt. A synthetic HTTP mock checked ranks, normalization, receipt and overwrite refusal; no Qdrant engine or benchmark ran. This is a preliminary query path: ingest and stored-vector verification, immutable image digest, failure receipts and concurrency remain open. Next implement Qdrant ingest/verification and Chroma adapter, then locked target smoke when the 50 GiB floor permits.

## Revision k: ANN recall scoring

Added `retrieval-comparison/ann_recall.py` to calculate top-k overlap with exact vector neighbours, with complete ranked-run validation and input hashes. Synthetic checks passed for a known 0.5 overlap and duplicate rejection. Ties at the exact boundary can penalize equivalent neighbours; identical-vector provenance still must be established separately. No engine run occurred. Next implement pinned Chroma/Qdrant adapters.

## Revision j: exact cosine reference

Added `retrieval-comparison/exact_vectors.py` for exhaustive cosine neighbours from identical canonical vectors, with strict ID, dimension, finite-value and nonzero checks, deterministic ID tie-breaking and hashed receipt. A synthetic fixture verified ordering, ties, receipt and zero-vector rejection; no engine or benchmark run occurred. It holds vectors in memory and does not yet calculate ANN recall. Next implement pinned Chroma/Qdrant adapters and ANN recall scoring; recheck host capacity before locked ingest.

## Revision i: paired relevance intervals

Added `retrieval-comparison/paired_bootstrap.py`, which scores two complete runs against the same validated inputs and bootstraps paired query differences with a recorded seed and percentile intervals. Synthetic checks passed for identical runs and a known constant nDCG difference; no engine or relevance comparison was run. Next implement pinned Chroma/Qdrant adapters and exact-vector ground truth; recheck ENG-UK capacity and exercise ingest under dt host-lock when the 50 GiB floor permits.

## Revision h: host floor and inventory

A read-only `df -g /Users/Shared/zeo` on ENG-UK via its tailnet name reported 37 GiB available, below the 50 GiB floor. No lock was acquired and no engine or gate run was started. Extended `retrieval-comparison/environment_receipt.py` with macOS inventory commands and an explicit default 50 GiB floor that writes a receipt and exits nonzero if unmet. A local synthetic floor-failure check passed; this does not establish a host lock or sufficient capacity throughout a run. Next recheck capacity and exercise `dost_ingest.py` on ENG-UK under dt host-lock when the floor permits; meanwhile implement pinned peer adapters, exact-vector ground truth and bootstrap scoring.

## Revision g: prepare and verify ingest mapping

Added `retrieval-comparison/dost_ingest.py` to construct deterministic safe keys, exact mapping, put-many manifest and title/newline/text bytes, rejecting oversized content. Verification checks the full store's IDs and keys and reads every document back for byte comparison. A synthetic mock accepted the fixture and rejected altered stored bytes and mapping; no engine ingest or benchmark was run. Verification assumes a quiescent dedicated store and uses a process per document. Next validate on the target engine, extend environment receipts and build pinned peer adapters.

## Revision f: connect CLI receipts to canonical runs

Added `retrieval-comparison/dost_to_run.py`: it checks query identity, receipt completeness and success, and converts exact engine keys using a complete one-to-one canonical mapping into the scorer's ranked TSV. Local synthetic checks passed for mapping and rejection of failed queries, unknown keys and inconsistent summaries. No engine was run. Next construct and verify the ingest mapping and stored document contents, extend environment receipts, and build pinned Chroma/Qdrant adapters. No speed or relevance result is claimed.

## Revision e: canonical data, scoring and host inventory

Added a BEIR JSONL/qrels converter selecting the qrels split and hashing inputs, a strict ranked-run scorer for judged recall and nDCG, and a host inventory receipt utility. A local synthetic fixture checked split selection, known scores and duplicate rejection; it is not an engine measurement. The scorer requires full depth up to 100 or corpus size and rejects missing queries. See `retrieval-comparison/README.md` for formats and limits. The receipt is inventory only, not proof of a lock or a complete benchmark environment. Engine adapters, canonical ID mappings, exact-vector ground truth, bootstrap intervals, pins and controlled host runs remain open.

## Revision d: dataset identity validation

Added `benchmarks/retrieval-comparison/validate_inputs.py` for a canonical document-ID list, query TSV and qrels TSV. It hashes all three, rejects duplicate or unknown IDs, invalid/negative judgments, and queries with no positive judgment. A local fixture checked valid inputs and rejection of unknown IDs, duplicate qrels and zero-positive queries. This is input validation, not a retrieval score or engine measurement; adapters for real dataset formats and qrels scoring remain to be written.

Read the maintainer's 13 December closeout at `matorclawson/org-zeroemployeeorg` commit `53a7bff41e7af4214a2af183e7c0dcf972ab7e25`, path `projects/dostoevsky/sow/dostoevsky-maintainer-CLOSEOUT-20261213.md`. Its outstanding work remains with that seat; no separate maintainer work was added to this SOW.

## Revision c: retrieval query accounting

Added `benchmarks/retrieval-comparison/dost_queries.py`, a first CLI BM25 adapter: it validates unique query IDs, records the input SHA-256, one JSONL entry per query with elapsed monotonic time, results or explicit error, and a final failure count. It refuses to overwrite a receipt and exits nonzero for any failed query. Local mock smoke checked success, no-valid-term failure, duplicate input and overwrite refusal; no engine performance was measured. It is process-per-query and not yet a common multi-engine harness, a qrels scorer, dataset validator, or a complete environment receipt. Next add those pieces and pinned inputs before any comparison.

Architect identifies ENG-UK as `eng-uk-0006-1.tail29b7b0.ts.net`; plan the vector matrix on ENG-UK with the 50 GiB free-space floor under its existing dt host-lock. Linux production-03/04 are suitable only for small smoke/build jobs. The Architect located the maintainer closeout at 53a7bff4 and directed a request to the maintainer, which has been sent.

## Revision b: first open item advanced

Audited the existing retrieval and streaming evidence paths. `benchmarks/retrieval/make_run.py` runs one CLI process per query, constructs BM25 queries and emits TREC rows, but skips queries without terms, has no per-query latency receipt and only supports the BrowseComp document ID mapping. `benchmarks/retrieval/README.md` documents a prior Lucene comparison and pin revisions; raw run files are not in the tree, only hashes and per-query aggregates. `rust/crates/dostoevsky-memory/README.md` describes earlier SciFact/SciDocs Chroma results, noting their host was shared; its stated figures are not a controlled same-host latency comparison. The current comparison requires new complete common input/ID validation, per-query accounting and raw timings and Chroma/Qdrant adapters. Do not conflate process-per-query BM25 timing with a persistent service or in-process IndexReader.

`benchmarks/comparison/ENGINES.md` records earlier non-Iggy/Fluvio comparisons, architecture and retention boundaries. `benchmarks/syncproof/README.md` makes clear that the trace tool cannot prove io_uring or mmap writes, and an unobserved sync is not evidence of absent durability. The old `origin/dostoevsky/peer-harness:benchmarks/idpublish/peers.py` tests acknowledged single publishes and restart, not end-to-end consumer latency, and uses Python temporary directories: do not run it without adapting its scratch location and validating the workload. No broker run or measurement has been made for this SOW.

Read-only production-04 inventory reported 2 Neoverse-N1 vCPUs, 3.7 GiB RAM and 8.4 GiB available under /srv/zeo-gates at the time. The connection incorrectly used an old SSH config with ENG-UK's numeric address; this was reported to the Architect and must not recur. The operator has now specified that this seat runs its own ENG-UK gate under `dt host-lock`, without Runtime admission. Do not assume the Linux inventory describes ENG-UK.

## Ledger and next

- `plan`: DELIVERED — plan pushed bcea8b3, Architect informed; hardware specifics and pins remain pre-run work.
- `retrieval-comparisons`: PROGRESS — Qdrant, Chroma embedded/HTTP and Dostoevsky smokes passed; SciFact test data and Chroma package artifacts pinned. Pin remaining environments and model, prepare common vectors, validate real inputs and remaining datasets under dt host-lock with the 50 GiB floor.
- `streaming-comparisons`: PROGRESS — inspect native broker/client capabilities and sync boundaries at explicit pins, implement produce/consume and end-to-end workload with ID integrity; notify dostoevsky-rust-perf when runnable with exact commit and settings. Candidate releases Iggy server-0.10.0 and Fluvio v0.18.1 are not yet verified pins.
- `publication-and-gate`: OPEN — preserve raw run data and failure cases; obtain CC and CX review, run exact-head gate directly on ENG-UK under dt host-lock, and use PR body first line `sow: <path>`. No PR or claims yet.
- `handover-input`: CLOSED — pinned 13 December maintainer closeout read (revision d).

All writes only within this worktree and each host's ZEO_ROOT. ENG-UK only by the tailnet name in seats' ssh_config. No heavy Mac mini runs. Stop or wait only when all open items actually meet the operator's hold conditions.
