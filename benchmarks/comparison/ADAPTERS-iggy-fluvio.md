# Iggy and Fluvio adapters: design (nothing built or run)

Pattern to follow: `benchmarks/embedded/cmd/kafka/main.go` plus `internal/servers/kafka.go`. A command starts the engine as its own process on loopback with trial-private ports and data directory (`internal/serverproc`), creates the stream before the timed span, publishes the same records with the same producer counts (1, 8, 32), restarts the engine, verifies every acknowledged record, and prints one receipt line. `run.sh` then needs one `case` branch per engine in `run_engine`.

## Iggy

- **Wire:** the server's HTTP API needs no new Go module: the durability page documents `201 Created` with an `Iggy-Durability` response header for a send that completed under the topic's policy, and `202 Accepted` with `Iggy-Durability: none` for `?ack=none`. The adapter uses `net/http` only, sends with the default acknowledged path, and treats any response whose `Iggy-Durability` is not `persisted`, or any 202, as a failed trial. A Go SDK or TCP client would be a new dependency, and `go.sum` has none: that is a council checkpoint, not a choice made here.
- **Topic:** created with `durability=persisted`, one partition, before the timed span (create-only option, cannot be changed afterwards).
- **Verification:** poll the partition from offset 0 after the restart and compare each acknowledged record by offset, as the Dostoevsky, SQLite and Redis adapters do.
- **Server:** built from the ASF source tarball (see `ENGINES.md`); the binary's sha256 and the build host go in the receipt. Receipt label: `iggy (persisted)`.
- **Read at the tag** (`core/server/src/http/handlers.rs`, `send_messages`, server-0.10.0, 20 Dec 2026): `POST /streams/{stream}/topics/{topic}/messages` takes a JSON body of partitioning plus base64 messages, goes through partition consensus, and by default answers 201 only after the quorum commit with a `confirmations` list of per-partition offsets; `?ack=none` answers 202 with `Iggy-Durability: none` and awaits nothing. Repeated POSTs are new mutations and are not deduplicated, so an ambiguous failure must fail the trial, never be retried (this matches the no-retry rule). The call needs an authenticated session (`POST /users/login`, JWT in `web/docs/server-api.http`), and `command.validate()` refuses an empty or oversized batch.
- **Still open before coding:** the 201's `Iggy-Durability` value is the topic's configured policy (`handlers.rs` lines 1703 to 1743 look it up with `topic_durability` and default to `replicated` when none is found), so the adapter's header check proves the topic was created with `persisted`, not that this write was synced; the strace check stays the evidence for the sync; whether one request carries one record (the workload counts per record; a batch of one is the matched choice); an `strace -f -e fdatasync,fsync` check on a one-record send to confirm the sync happens before the reply.

## Fluvio

- **Not comparable at the same acknowledgment meaning** (see its `ENGINES.md` row: no fsync of the log or index was found). The adapter would only produce a clearly labeled "per-write flush, no fsync" bar, and only if the maintainers want that bar published at all.
- **Client:** none for Go in the release; the Rust client or CLI (`fluvio produce`) would be the route, i.e. a Rust adapter beside `benchmarks/clients/rust` rather than a Go command, with a per-process cost the Go engines do not pay. That changes what is measured, so the label and the notes must say so.
- **Recommendation:** do not build it until the stream-pillar owner decides the unmatched bar is worth publishing.

## Shared rules

Trials are never retried; a failure prints FAILED. Memory is the harness plus every server process (`server_rss_KiB`, `total_rss_KiB`). A trial aborts when available memory falls below 300 MiB, which the Iggy build and a JVM-free Rust server may or may not stay under on the 3.7 GiB host; confirm during smoke.
