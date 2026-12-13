---
genre: sow
sow: dostoevsky-maintainer
project: dostoevsky
status: PROGRESS
created: 2026-12-13
---
# SOW-09: ship durable and context-window memory

Owner: dostoevsky-maintainer. Baseline: upstream main `7cebc740943fd83b148adf26af825fb258cbdd98`, inspected 13 Dec 2026. This combines the remaining shipping work of SOW-03 with the context-window system. A merged feature is not evidence of a deployed service. This inventory is source inspection, not a new test or performance measurement.

## Definition of done

A documented, repeatable deployment ingests and reconciles the agreed SOW and mail sources into a running instance accessible to authorized seats; agents can obtain bounded startup context and retrieve exact source bytes on demand. The operating contract covers grants, recovery, missing and oversized records, secrets, concurrency, upgrades, backup and restore. A named owner and receipt prove an end-to-end seat workflow including restart, an edit, mail and a refused or redacted spill. Sizing at 1M and then 3M records is measured and retained with inputs and limitations. Release artifacts and installation instructions are available through the approved release path. Any scope changes or missing integration are recorded here before declaring shipped.

## What exists at the baseline

- `rust/crates/dostoevsky-memory` and the `dostoevsky mem` CLI implement local durable records, stable revision IDs, get, reconcile, mail-sync, resume, lexical search and rebuildable indexes; see `rust/crates/dostoevsky-memory/README.md` for contracts and limitations. Reconciliation reports files above 1,000,000 bytes as Git-only; domain reader lists are explicitly not security access control. A store is held exclusively by a command, so concurrent opens can fail busy.
- Context tools include tags, probe/intersect, exact offset fetch, causal walk, live-head, bounded role manifests, a read-only stdio MCP server, and output spill with secret refusal or redaction. `docs/memory-agent-quickstart.md`, `docs/skills/dostoevsky-memory/SKILL.md` and `scripts/hooks/dostoevsky-post-tool-use.sh` describe the local workflow. BM25 is lexical and does not guarantee semantic retrieval.
- Existing recorded retrieval comparisons are in `docs/benchmarks.md` and the memory crate README; they have distinct datasets and caveats. They do not establish performance of the planned deployed workload or 1M/3M sizing.
- SOW-03's fixed synthetic input contains 11,542,963,727 bytes at 1M and 34,629,798,404 bytes at 3M, drawn from SOW file sizes; mail sizes are excluded. The earlier 1M run was withdrawn before execution. Neither size has a result.

## Missing or unverified

1. Current deployment, ingestion schedule, mailbox integration, grants, backup and seat adoption have not been verified. The prior SOW-03 goal of an ENG-UK instance serving SOW and mail through one CLI is not established by the local code. Ask streamem owner for deployment and receipts; decide the shared service architecture and access boundary before promising remote access.
2. An end-to-end context-window workflow with the actual agent harness, bounded manifest, spill, retrieval and restart needs a reproducible receipt. Validate secret refusal/redaction and oversize handling, concurrent access, stale state, index rebuild and recovery against actual deployment; record limitations and owners for gaps.
3. Rebuild the sizing harness on current main using put-many, pin input and binaries, report ingest, disk by kind, RSS, reopen and lookup distributions, and retain raw results. Run 1M first and 3M only after 1M passes. This size mix is not an acceptance corpus and excludes mail. ENG-UK must remain above 50 GiB free throughout; no run until safe capacity and a working guard exist. Preliminary working-space budgets are 30 GiB and 55 GiB respectively, in addition to the floor; validate against the actual job before dispatch.
4. Agree release version, tagged main, reproducible builds, checksums, release notes, and installation/upgrade path. Publishing and signing are through zeoruntime and ZEOconnect. The workspace currently has `publish = false`; package availability is not established. Track crates.io, PyPI and npm separately with the clients owner.

## Sequence and evidence

1. Inventory deployed state and requirements with streamem and seat users; capture exact source heads, ownership and missing dependencies here. Freeze a small representative end-to-end acceptance fixture with expected results.
2. Implement and review remaining integration and operational gaps in small changes, with CC and CX readers and exact-head gate receipts. Preserve refusal and recovery behavior; do not infer security from the reader lists.
3. Complete the cold SOW-04 run separately. Rebuild and dispatch the locked sizing runs when capacity permits, copy off and verify raw evidence before releasing stages, and record failures as well as passes.
4. Run the end-to-end acceptance and recovery scenarios on the intended host; document commands and observed results. Deliver bounded context and exact retrieval to a real seat and obtain its acceptance.
5. Release through the approved path and record the tag, artifact digests, package URLs and deployment receipt. Mark shipped only after every definition-of-done item has evidence or an explicitly approved scope change.

## Current actions, 13 Dec

- boot9 submitted to production-03 at 04:20Z under `zeo-gate-run`; result pending. This is cold boot evidence, not a sizing result.
- ENG-UK reported approximately 52 GiB available at 04:18Z: insufficient for either sizing budget plus the floor. Architect informed of the estimate. Capacity can change; recheck under the host lock.
- Streamem owner asked for the live inventory. Benchmarks, clients, performance, zeoruntime and ZEOconnect have been asked for their respective inputs. Their replies and acceptance evidence remain outstanding.
