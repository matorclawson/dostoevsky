# Workflow comparison with Temporal: plan (draft, nothing measured)

Status: design only. No engine has been installed, built or run for this plan. Every version, setting and checksum below is a placeholder to be filled from vendor sources before a run, as `benchmarks/comparison/ENGINES.md` does for the stream engines.

## Workloads (the same shapes Dostoevsky already measures)

Taken from `docs/workflow-wait-scale.md` and `docs/workflow-commit-boundary.md`, so the comparison reuses published fixtures rather than new ones:

1. **Chain throughput.** 512 workflows, each 3 sequential activities with one-byte input and result; 1, 8 and 32 concurrent callers; report workflows/s and p99 per workflow. A second shape uses 30 activities.
2. **Signal wait at scale.** Runs parked at a signal step, then a burst of 1,024 signals from 32 senders; report acknowledgment p99 and signal-to-activity-start p50/p99.
3. **Reopen after a stop.** Stop the server or process, start it fresh, and time until the parked runs are visible and the queue serves; also resident memory after the reopen.
4. **Crash recovery.** SIGKILL during a run; after restart every acknowledged workflow start and every acknowledged activity completion is present exactly once.

## Fairness rules

- Same host, one engine at a time, data on the ext4 disk (never tmpfs), disposable data directory, engine removed at the end.
- Same acknowledgment meaning: "acknowledged" counts only after the engine's own durable commit. Dostoevsky syncs before reply. Temporal's durability is that of its persistence store (SQLite, PostgreSQL or Cassandra): the settings that decide whether a commit reaches stable storage must be taken from the store's own documentation and cited, or the bar says "not verified".
- Temporal is measured as a server (frontend, history, matching and worker services, in one `temporal server start-dev` process or a separate cluster) over loopback; Dostoevsky is measured in process and through its gateway. The chart labels say which, and the memory total includes every server process, as in `ENGINES.md`.
- The activity is a no-op in both engines. Network calls and application work are not timed.
- Trials are never retried; a failed trial is printed FAILED. Medians over the same trial count for both engines.

## To establish before any run

- Temporal server: latest release is v1.33.0 (17 Dec 2026, github.com/temporalio/temporal), with `temporal_1.33.0_linux_arm64.tar.gz` and `..._linux_amd64.tar.gz` assets. The Temporal CLI v1.11.0 (17 Dec 2026, github.com/temporalio/cli) carries the dev server and publishes `checksums.txt` beside `temporal_cli_1.11.0_linux_arm64.tar.gz`. The server release also lists a `checksums.txt` asset, so either can be verified; zeo-rt checks the digest on the host before a run. Both read with `gh api` on 20 Dec 2026, not yet downloaded or run. The load generator is Rust (no new standalone Go). Whether Temporal's Rust SDK is fit for it, and at which version, is still to read and pin; it would be a new dependency, so a council checkpoint.
- Which persistence the comparison uses, and its fsync settings with citations. Read so far (20 Dec 2026, `common/persistence/sql/sqlplugin/sqlite/plugin.go` at v1.33.0): the SQLite plugin turns every `ConnectAttributes` key outside a short non-pragma list (`mode`, `modeof`, ...) into a `_pragma` DSN parameter, and it warns when `MaxConns > 1` without `journal_mode=wal`. So a file-backed server can be configured with `journal_mode=wal` and `synchronous=FULL`, the same setting `benchmarks/comparison/ENGINES.md` uses for the SQLite engine, and cited to SQLite's own pragma page. In-memory mode (`mode=memory`) must not be used: nothing is durable. Temporal's own file-backed configs set them: `config/development-sqlite-file.yaml` at v1.33.0 has `journal_mode: wal`, `synchronous: 2` (FULL) and `maxConns: 1`, and the embedded template `common/config/config_template_embedded.yaml` defaults to `journal_mode` wal, `synchronous` 2 and `busy_timeout` 10000 (overridable by `SQLITE_JOURNAL_MODE`, `SQLITE_SYNCHRONOUS`). Whether the CLI dev server's `--db-filename` path uses that template was not read; a standalone server with an explicit config naming these values is the safer choice, and the receipt records the config file's hash. PostgreSQL is the second option (its `synchronous_commit` and `fsync` settings would be cited from its documentation).
- Host class (production-03/-04 through the gate-job route) and whether the install is allowed under the write-only-under-ZEO_ROOT rule.
- Whether Dostoevsky's workflow API surface used here is the public one (`benchmarks/workflow/public-api.txt` shows the existing runs).

## Deliverables

`benchmarks/workflow-compare/run.sh`, a Temporal load generator, an `ENGINES.md`-style versions-and-settings file, and exact-SHA receipts.
