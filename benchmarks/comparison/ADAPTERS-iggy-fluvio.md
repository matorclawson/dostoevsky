# Iggy and Fluvio adapters: design (nothing built or run)

Pattern to follow: the language client benchmarks. The Go harness under `benchmarks/embedded` was removed from `main` (commit 1172515e), so an adapter is now two pieces of Rust and one line of shell:

- `benchmarks/clients/rust/serve` (standard library only) starts the engine on a private loopback port with a trial-private directory, confirms that the process answering is the one it launched, and reports its memory. An engine is added to `ENGINES`, given its configuration in `servers::start` and its identity check in `confirm` (`src/servers.rs`), and listed in the usage text (`src/main.rs`).
- `benchmarks/clients/rust/worker` publishes, reads every acknowledged record back and prints the receipt line. An engine is one `Adapter` (`publish`, `read`, `close`, `client_name`, `client_build`) registered in `engines()` (`src/adapters.rs`).
- `benchmarks/clients/run.sh` runs the cell once the engine's name is in `CLIENT_ENGINES` (`serve_engine` maps a name only where the two differ).

This workload is not the removed comparison's (see the worker's README, "The record"), and results from the two are not put in one table.

## Iggy

- **Wire:** the server's HTTP API can be spoken with the standard library: the durability page documents `201 Created` with an `Iggy-Durability` response header for a send that completed under the topic's policy, and `202 Accepted` with `Iggy-Durability: none` for `?ack=none`. The adapter sends with the default acknowledged path and treats any response whose `Iggy-Durability` is not `persisted`, or any 202, as a failed trial. An Iggy client crate would be a new dependency in `worker/Cargo.lock`: that is a council checkpoint, not a choice made here. Without one, the adapter carries its own small HTTP, base64 and response reading, and the receipt's client name says it is ours.
- **Topic:** created with `durability=persisted`, one partition, before the timed span (create-only option, cannot be changed afterwards).
- **Verification:** poll the partition from offset 0 after the restart and compare each acknowledged record by offset, byte for byte, as the worker does for every engine. `verify_mode` is `per_record` or `stream` according to how the poll is made.
- **Server:** built from the ASF source tarball (see `ENGINES.md`); the binary's sha256 and the build host go in the receipt. Receipt label: `iggy (persisted)`.
- **Read at the tag** (`core/server/src/http/handlers.rs`, `send_messages`, server-0.10.0, 20 Dec 2026): `POST /streams/{stream}/topics/{topic}/messages` takes a JSON body of partitioning plus base64 messages, goes through partition consensus, and by default answers 201 only after the quorum commit with a `confirmations` list of per-partition offsets; `?ack=none` answers 202 with `Iggy-Durability: none` and awaits nothing. Repeated POSTs are new mutations and are not deduplicated, so an ambiguous failure must fail the trial, never be retried (this matches the no-retry rule). The call needs an authenticated session (`POST /users/login`, JWT in `web/docs/server-api.http`), and `command.validate()` refuses an empty or oversized batch.
- **Still open before coding:** the 201's `Iggy-Durability` value is the topic's configured policy (`handlers.rs` lines 1703 to 1743 look it up with `topic_durability` and default to `replicated` when none is found), so the adapter's header check proves the topic was created with `persisted`, not that this write was synced; the strace check stays the evidence for the sync; whether one request carries one record (the workload counts per record; a batch of one is the matched choice); an `strace -f -e fdatasync,fsync` check on a one-record send to confirm the sync happens before the reply.

## Fluvio

- **Not comparable at the same acknowledgment meaning** (see its `ENGINES.md` row: no fsync of the log or index was found). The adapter would only produce a clearly labeled "per-write flush, no fsync" bar, and only if the maintainers want that bar published at all.
- **Client:** the route is the Rust client crate (a new dependency: a council checkpoint) or driving the CLI (`fluvio produce`), which pays a per-process cost the other adapters do not. The second changes what is measured, so the label and the notes must say so.
- **Recommendation:** do not build it until the stream-pillar owner decides the unmatched bar is worth publishing.

## Shared rules

Trials are never retried; a failure prints FAILED. The server's memory is measured by `serve` and the client's by the worker (`server_rss_KiB`, `total_rss_KiB`). The removed harness aborted a trial when available memory fell below 300 MiB; the Rust driver was not read for an equivalent, so confirm the host has room for the Iggy server during smoke.
