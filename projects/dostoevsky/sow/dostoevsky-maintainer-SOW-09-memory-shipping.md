---
genre: sow
sow: dostoevsky-maintainer
project: dostoevsky
status: PROGRESS
rev: m
supersedes: l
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

## Revision b (13 Dec, 04:26Z)

Client readiness at main `7cebc740`: the Rust facade is versioned 0.5.0 but publishing is disabled; Node and Python bindings exist, with current-head clean package jobs pending. WASM is a codec, not an embedded store. Go C ABI and Rust-backed module remain in the clients owner's SOW-08. Source: `/Volumes/ZeoWorkCS/zeo/work/dostoevsky-clients/READINESS-20261213.md`. No package publication or current-head package test pass is claimed. I own engine-crate publishing preparation; zeoruntime and ZEOconnect have been asked for the credential and signing handoff.

At 04:25Z ENG-UK reported 49,558,428 KiB free (about 47.3 GiB), while the Rasa render was active; the Architect has held sizing. The 50 GiB condition is not met, so do not start a sizing build or run there. Old bbp1 and bbm4 folders occupy roughly 5.6 and 4.6 GiB; their result packets are locally verified, but a full folder copy has not been verified. Preserve them until safely copied and verified. The Architect has the space finding. Next: complete that copy-off and release, freeze and validate the memory acceptance fixture, and rebuild the sizing harness before dispatch becomes possible.

## Revision c (13 Dec, 04:28Z): acceptance cases frozen

Added `projects/dostoevsky/acceptance/memory/README.md`, a reviewable fixture specification for reconciliation, exact retrieval, restart and rebuild, bounded context, agent MCP and spill, refusal, oversize and synthetic mail. It defines pass conditions and required raw evidence, including the actual harness and seat acceptance. This is a specification, not a test or proof of deployment. Next: implement pinned synthetic inputs and execute under the ENG-UK lock once space and the active render permit; continue the stage archive verification and collect boot9 when it ends.

## Revision d (13 Dec, 04:29Z): bbp1 archived and released

The full ENG-UK `dost-bbp1.XmbgQkG6` stage was streamed to `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-stage-archive/bbp1.tar`; its SHA-256 matched a second remote tar stream (`bbp1.sha256` and `bbp1-remote.sha256` beside it). No stage holder was listed by lsof; the contents and empty stage directory were removed. ENG-UK then reported 50,985,676 KiB available, still below 50 GiB; concurrent render writes make a before/after attribution invalid. The bbm4 folder still requires verified copy-off and release. No sizing job has run.

## Revision e (13 Dec, 04:32Z): bbm4 archived and released

The full ENG-UK `dost-bbm4.J1S5FDJQ` stage was copied to `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-stage-archive/bbm4.tar`; its SHA-256 matched a second remote tar stream (`bbm4.sha256` and `bbm4-remote.sha256` beside it). No stage holder was listed by lsof; the contents and empty stage directory were removed. ENG-UK then reported 55,924,448 KiB available (about 53.3 GiB), while the render was active. This is above the 50 GiB floor but below the provisional 80 GiB required for 1M; sizing remains held. Next: implement the fixture inputs and rebuild the sizing job without running it on ENG-UK during the render; collect boot9 after it completes.

## Revision f (13 Dec): synthetic baseline inputs

Added three pinned synthetic inputs and a manifest generator under `projects/dostoevsky/acceptance/memory/`. The SOW has two revisions and the mail record is independent. A local read-only validation confirmed three TSV rows, content digests, ID suffixes and order values. This does not run the engine or prove acceptance; state, secret, exporter and harness inputs remain to be pinned. Next: run the fixture against the release candidate under the ENG-UK lock when the render and capacity permit; build the separate sizing harness.

## Revision g (13 Dec): reconcile and bounded-context inputs pinned

Added ordered reconcile JSONL generation and four synthetic rule, frontier and intent inputs under `projects/dostoevsky/acceptance/memory/`. The old and new frontier use distinct record keys and the same state key, in insertion order. A local read-only check validated seven JSON rows, unique revision identities and input digests. No engine, host, harness or deployment acceptance has run. Next: run reconciliation and bounded-context scenarios against a pinned actual binary under the ENG-UK dt lock, including idempotence, restart, byte bounds and exact offset retrieval; pin the exporter and secret fixtures separately. SOW-03 sizing remains below the recorded capacity floor and its guarded runner is incomplete.

## Revision h (13 Dec, 05:46Z): CLI acceptance job dispatched

Submitted `dostoevsky-maintainer-memaccept1` on ENG-UK under the dt host-lock; it acquired a slot at 05:45Z. Controller `/Users/Shared/zeo/jobs/dost-memaccept1-controller.t7mdqbIF`, stage `/Users/Shared/zeo/jobs/dost-memaccept1.CqnjUcgu`, local dispatch and pinned inputs `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept1/`. The job builds source `7cebc740943fd83b148adf26af825fb258cbdd98` offline with the retained vendor archive, records the binary hash, then runs the seven-input reconcile fixture, repeated snapshot, exact gets, bounded role manifest and reindex. Its 65 GiB preflight is a reserve, not a guarantee against concurrent disk use. The job is running; no result or acceptance pass is claimed. The CLI check is recorded as `projects/dostoevsky/acceptance/memory/check-cli.py`; it does not yet assert manifest semantics or exact offset fetch, harness restart, deployment or seat acceptance.

Next: collect the controller exit and stage packet, verify SHA256SUMS, inspect build and each command output, independently check chain/current, role rule and frontier membership and offset fetch against inputs, and record actual PASS/FAIL/NOT RUN. Extend the locked run for missing offset and copied-index recovery checks; pin synthetic exporter and secret inputs. SOW-03 remains held: observed 71,998,032 KiB free before this job, below the provisional 80 GiB for 1M.

## Revision i (13 Dec, 05:47Z): first dispatch failed; corrected job submitted

`memaccept1` exited 1 before acceptance: the build command selected the `dostoevsky` library, not `dostoevsky-cli`, and then could not find a CLI binary. Its packet was copied to `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept1/packet` and SHA256SUMS verified. No engine checks ran. The corrected `memaccept2` builds `dostoevsky-cli` and uses the workspace's configured output path; submitted at 05:46Z under dt, controller `/Users/Shared/zeo/jobs/dost-memaccept2-controller.xl5Nxz49`, stage `/Users/Shared/zeo/jobs/dost-memaccept2.asWdSkKO`, inputs and dispatcher `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept2/`. Result pending; no pass claimed.

Next: collect and verify the corrected packet and its controller log; inspect build and all CLI outputs, then complete the semantic, exact-offset and recovery checks listed in rev h. Update this SOW with observed results and preserve failures.

## Revision j (13 Dec, 05:48Z): bounded CLI fixture results

`memaccept2` completed under the ENG-UK dt host-lock with controller and job exit 0. The packet was copied to `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept2/packet` and all SHA256SUMS verified. Source `7cebc740943fd83b148adf26af825fb258cbdd98`, binary SHA-256 `e2ad409c3c5cef2bbe3509c44303283ff6beeeaff45ff5a69eab4e30f9c0855a`. The seven synthetic records reconciled; repeat reported seven recorded, zero puts and identical snapshot. All seven `get` outputs matched source bytes. Chain contained SOW orders 1 and 2, current was order 2. The 1,571-byte role manifest contained the rule and newer frontier, omitted the old frontier, and returned pointers; CLI reindex and separately reopened snapshot succeeded. These are local CLI results, not deployment or harness acceptance.

NOT RUN: exact fetch of manifest offsets, explicit too-small rule bound, copied-index deletion and recovery, held-store refusal, actual harness restart and MCP/spill, synthetic secret refusal/redaction, oversize/conflict/domain refusal and approved mail exporter. Next: execute those under the lock with the pinned binary and record raw evidence; pin the missing fixtures and owners. SOW-03 1M/3M remains NOT RUN.

## Revision k (13 Dec, 05:50Z): exact offsets and copied-index recovery

ENG-UK `memaccept5` ran under dt host-lock using the binary hash pinned in rev j and a copy of that synthetic store; exit 0. Offset fetches 3 and 5 decoded byte-for-byte to the rule and current frontier inputs. A 256-byte role-manifest limit exited 2 with a standing-rule refusal. Removing only the copied store's derived index caused it to rebuild; role manifest and snapshot matched the pre-removal values. Packet `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept5/packet` has verified SHA256SUMS; the checker is `projects/dostoevsky/acceptance/memory/check-recovery.py`. This does not establish harness restart, held-store behavior or deployment recovery.

Two preceding attempts are retained: `memaccept3` exited 1 because the checker expected a JSON array instead of the actual `items` envelope; `memaccept4` exited 1 because limit 1 is rejected by argument validation before the intended standing-rule check. Both packet checksums verified under `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept{3,4}/packet`; neither failure is an engine failure.

Next: run held-store refusal and reopen after the holder exits; pin synthetic secret and mail-exporter fixtures, run MCP/harness restart and spill, oversize/conflict/domain refusals and real-seat acceptance. SOW-03 sizing still needs the guarded runner and adequate reserve; 1M/3M remain NOT RUN.

## Revision l (13 Dec, 06:01Z): held journal lock and reopen

ENG-UK `memaccept6` ran under the dt host-lock using the rev j pinned binary and a copy of the synthetic store. An independent process held the store's `journal.lock` with an exclusive flock; `mem snapshot` exited 3 with `lock data directory: resource temporarily unavailable`. After the holder exited cleanly, snapshot succeeded and matched the pre-lock bytes. The packet at `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept6/packet` passed SHA256SUMS verification; checker `projects/dostoevsky/acceptance/memory/check-held-lock.py`. This simulates the engine's journal lock and does not demonstrate contention with a second engine process or live deployment.

Next: pin synthetic secret and mail-exporter fixtures; run actual harness MCP restart and spill, oversize/conflict/domain refusals and real-seat acceptance. SOW-03 sizing remains NOT RUN.

## Revision m (13 Dec, 06:32Z): synthetic secret spill

ENG-UK `memaccept7` ran under dt host-lock on a copy of the synthetic store with the rev j pinned binary. The five dummy scanner shapes in `inputs/synthetic-secret.txt` were refused by default without a snapshot change. Redaction reported five matches; its response, fetched record and raw store files contained none of the five fixture markers. Exit 0 and packet checksums verified at `/Volumes/ZeoWorkCS/zeo/jobs/dostoevsky-maintainer-memaccept7/packet`; checker `projects/dostoevsky/acceptance/memory/check-spill.py`. This is a local CLI check, not a harness restart or a live deployment receipt.

Next: pin the approved synthetic mail exporter and exercise its update and repeat; run harness MCP restart and spill, oversize/conflict/domain refusals and real-seat acceptance. SOW-03 sizing remains NOT RUN.
