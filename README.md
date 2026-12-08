# Dostoevsky

<p>
<a href="https://go.dev/doc/devel/release"><img alt="Go 1.22 or later" src="https://img.shields.io/badge/go-1.22%2B-00ADD8"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
<img alt="Standard library only" src="https://img.shields.io/badge/dependencies-standard%20library%20only-brightgreen">
<a href="https://github.com/rodriveracom/dostoevsky/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/rodriveracom/dostoevsky?include_prereleases"></a>
</p>

**Once Dostoevsky says yes, the record is on disk: durable streaming from one small Go server with no dependencies.**

Dostoevsky keeps topics, idempotent publish and consumer checkpoints in one fsync-backed journal. Run it as a server and call it from Python, JavaScript/TypeScript, Java and Rust over HTTP, or embed it in a Go program. A native binary protocol server (`dostoevsky-server`) and native clients are on `main` too ([status](#status)); the quick start below uses the HTTP gateway.

<p align="center">
<img src="docs/img/quickstart.svg" alt="Terminal: a job is published and read, the gateway is killed with SIGKILL and restarted, and publishing the same ID again returns the same offset.">
</p>

<sub>A real, scripted run of the quick start below: <code>scripts/readme_capture.py</code> runs the same commands, and starts and kills the gateway itself.</sub>

## Quick start

On Linux or macOS with Go 1.22+ (with a Go older than 1.27, this repository fetches 1.27.0 on first use), Python 3.10+, Git and Make. Start the gateway in the background, on loopback port 8787:

```sh
git clone https://github.com/rodriveracom/dostoevsky.git && cd dostoevsky
export DOSTOEVSKY_TOKEN=$(go run ./cmd/dostoevsky-gateway -gen-token)   # keep it secret
make dev-gateway &            # wait for the "listening" line
```

Then publish and read:

```sh
export PYTHONPATH=clients/python
make dev-client-python        # publishes a job, reads it back, saves a checkpoint
PY='import os; from dostoevsky_client import Client; c = Client("http://127.0.0.1:8787", os.environ["DOSTOEVSKY_TOKEN"])'
python3 -c "$PY; print(c.publish('jobs', b'paid', id='order-1'))"
```

Now force-kill the gateway and start it again. `'%?dev-gateway'` names that background job, whatever else your shell is running:

```sh
kill -9 '%?dev-gateway'
make dev-gateway &            # wait for the "listening" line again
```

Publish the same thing once more, then read it:

```sh
python3 -c "$PY; print(c.publish('jobs', b'paid', id='order-1'))"   # the same offset as before
python3 -c "$PY; print(c.read('jobs', 0, 1).value)"                 # b'paid'
```

The record survived, and the repeated publish did not create a second one. Stop the gateway with `kill '%?dev-gateway'` when you are done.

JavaScript, TypeScript, Java and Rust: [client guide](docs/clients.md). In Go, [embed the library](#embed-it-in-go) instead. Words used: [glossary](docs/glossary.md).

## What makes it different

* **Acknowledged means synced.** A publish returns after the journal is synced to disk. Concurrent writers share a sync.
* **Retries are safe.** A retry with the same key, ID and value returns the original offset, until retention removes the record. IDs are scoped to a partition; reusing one there with different content is refused.
* **State and offset commit together.** A consumer's checkpoint and its processor state are one journal entry.
* **Library or server.** The same journal runs inside a Go program or behind a gateway with clients for Python, JavaScript, TypeScript, Java and Rust.
* **Small.** Standard library only. In the published [publisher gate](docs/publisher-gate.md) on Linux AMD64, median peak memory at 32 producers was 11.1 MiB, against 43.6 MiB for embedded JetStream.

**Choose something else if** you need replication or automatic failover (each partition has one durable copy), a proven throughput lead over Redis Streams (none is established with the [native server](#measured-results-native-protocol-server); over the HTTP gateway Redis was ahead in every cell [we measured](#measured-results-language-clients)), or a fast restart over a long history with the default storage (it replays its whole journal when it opens; the opt-in [segmented store](docs/segmented-recovery.md) does not).

<p align="center">
<img src="docs/img/architecture.svg" alt="Producers feed a group commit queue, which writes checksummed frames to the journal with one fdatasync per group before acknowledging. Consumer groups commit state and offset together. A notifier wakes subscribers.">
</p>

## Measured results: native protocol server

Python clients, one 512-byte record per request (**no batching**), durable acknowledgment, 2,048 timed messages per cell, five rounds, loopback on one Linux ARM64 host with ext4. Dostoevsky ran `dostoevsky-server` at commit `ed99753f` **with segmented storage, which is opt-in and not the default**. Median records per second (median p99 in ms):

| Producers | Dostoevsky (native) | Redis Streams | NATS JetStream | Kafka |
|---:|---:|---:|---:|---:|
| 1 | 619 (4.5) | 587 (5.1) | 468 (5.4) | 215 (10.3) |
| 8 | 2,268 (10.1) | 2,128 (8.3) | 626 (26.9) | 302 (46.1) |
| 32 | 5,059 (13.4) | 4,306 (52.9) | 712 (83.9) | 281 (176.8) |

* Faster than JetStream and Kafka in these unbatched runs (in an earlier run without Redis, one Dostoevsky trial at 1 producer fell inside JetStream's range).
* p99 lower than Redis at 32 producers.
* **No throughput difference from Redis is established** at 1, 8 or 32 producers: the trials overlap. Redis ran without publish deduplication.
* **Not the smallest memory.** Server memory in MiB, as median resident size when ready (`VmRSS`) and the range of per-cell median peaks: Redis 7.5 and 9.1 to 10.8; JetStream 13.9 and 21.9 to 28.3; Dostoevsky 18.2 and 26.5 to 31.6; Kafka 394 and 418 to 424. A peak is the process's lifetime high-water mark (`VmHWM`) read at the end of each cell, so a later cell can carry an earlier cell's peak.
* These are short runs over a short history. They say nothing about sustained rates, batching or long histories.

Every trial line, including the runs without Redis and the two failed runs, is in [docs/results](docs/results/README.md).

## Measured results: language clients

**Redis Streams has the highest throughput in all 12 cells below.** Dostoevsky was measured **over HTTP/1.1** through its gateway; Kafka, NATS and Redis used their native protocols. These numbers say nothing about Dostoevsky's native protocol, which is measured [above](#measured-results-native-protocol-server).

Median records per second (median p99 in ms), 5 trials of 120 s each, 512-byte records, acknowledged after each engine's durable acknowledgment, loopback on one Linux ARM64 host with ext4:

| Client | Producers | Dostoevsky (HTTP) | Kafka 4.4.0 | NATS 2.15.3 JetStream | Redis 8.12.0 Streams |
|---|---:|---:|---:|---:|---:|
| Python | 1 | 561 (4.44) | 339 (7.45) | 500 (4.76) | 625 (4.27) |
| Python | 8 | 1,908 (9.46) | 407 (37.70) | 740 (21.38) | 2,395 (7.83) |
| Python | 32 | 2,825 (26.88) | 405 (141.60) | 804 (69.87) | 5,505 (14.94) |
| JavaScript | 1 | 270 (7.16) | 351 (7.09) | 581 (4.27) | 643 (4.10) |
| JavaScript | 8 | 1,309 (22.47) | 407 (37.70) | 778 (18.42) | 2,756 (6.74) |
| JavaScript | 32 | 2,181 (51.83) | 376 (150.32) | 798 (71.27) | 8,249 (8.06) |
| Java | 1 | 490 (5.15) | 353 (7.67) | 639 (4.14) | 709 (3.90) |
| Java | 8 | 1,980 (10.34) | 389 (43.77) | 833 (18.97) | 3,218 (5.92) |
| Java | 32 | 3,403 (23.15) | 376 (172.78) | 797 (76.41) | 9,046 (8.56) |
| Rust, before the fix below | 1 | 23 (48.35) | 371 (6.67) | 675 (3.86) | 735 (3.82) |
| Rust, before the fix below | 8 | 185 (48.83) | 415 (37.70) | 828 (19.16) | 3,218 (6.48) |
| Rust, before the fix below | 32 | 735 (49.81) | 402 (138.81) | 864 (66.47) | 10,299 (7.45) |

Latency percentiles are upper bin edges, at most 1% above the true value. All 240 trials completed, and every acknowledged record was read back.

* **Server memory:** the Dostoevsky gateway's median peak was 13 to 36 MiB, the smallest in all 36 comparisons of this run. The later native-server runs did not repeat that: JetStream and Redis used less. The figure is the sum of each server process's highest sampled resident peak (`VmHWM`): the peaks need not occur at the same time, and pages shared between processes (Redis's append-only-file children) can be counted more than once. NATS used 67 to 76 MiB and Kafka 567 to 645 MiB; Redis's lowest was 53 MiB, and it grows with the records it holds in memory. Whether Dostoevsky's memory stays flat as history grows was **not measured** by this run.
* **Where Dostoevsky loses besides Redis:** NATS is faster with one producer in Java, JavaScript and Rust; Kafka is faster with one producer in JavaScript; the unfixed Rust client was behind every competitor at 1 and 8 producers, and behind NATS and Redis at 32. The Dostoevsky client processes in JavaScript and Java used more memory than most or all competitor clients in those languages.

Durability settings:

| Engine | Server | Producer |
|---|---|---|
| Dostoevsky | `fdatasync` before acknowledgment; concurrent writers share syncs | one record per HTTP request, no retries |
| Redis | `appendonly yes`, `appendfsync always`, `save ""` | one `XADD` per record, no retries |
| NATS JetStream | `sync_interval: always`, file storage, 1 replica | each publish awaits its ack, no retries |
| Kafka | `log.flush.interval.messages=1`, `min.insync.replicas=1`, replication factor 1 (fsync per message is inferred from the setting) | `acks=all`, no idempotence, no retries; `linger.ms=0` where set (Python also `batch.num.messages=1`), KafkaJS one message per send |

These settings are read from the source; the run did not trace `fsync` calls. Source commit `d7b967ae805b14817b47a8c83314f3735e100198`. The [trial lines](docs/results/2026-11-26-language-clients.log) are published; They are the lines of that run's `languages.log` (SHA-256 `e348999f1f97e75975a3d557e59b189b621a996e7bab3021311ac32d67682102`); `HOST.log` SHA-256 `f94a43ce457981f8d76128099a1ebb73caae675d09cfbe2d73a6987fac0201ca` is the run's host record. Both digests are of original files held privately.

### Rust: the `TCP_NODELAY` fix

The Rust client stalled for about 43 ms per request. [PR 74](https://github.com/rodriveracom/dostoevsky/pull/74), now on `main`, sets `TCP_NODELAY`. A separate alternating A/B on the same host, Dostoevsky only, 5 rounds of 120 s, 30 of 30 trials passing:

| Producers | Before, records/s | After, records/s | Before p99 ms | After p99 ms |
|---:|---:|---:|---:|---:|
| 1 | 23 | 587 | 52.35 | 5.15 |
| 8 | 182 | 2,419 | 54.48 | 8.31 |
| 32 | 728 | 6,617 | 52.35 | 10.65 |

The [trial lines](docs/results/2026-11-27-rust-nodelay-ab.log) are published; They are the run's per-trial log lines with the arm added; `HOST.log` SHA-256 `baae763942642f13ca52f6a45edf7c5260955367123e08435c1d29df82f0d27c` is the run's host record, held privately. These rows come from a different run and are not a head-to-head with the table above.

## Measured results: embedded Go library

**Durable topics and stateful stream processing that you embed in a Go program: no broker, no dependencies, standard library only.**

| | Dostoevsky | Embedded JetStream | Receipt |
|---|---:|---:|---|
| Throughput, 32 producers, median | **36,422 msg/s** (9x) | 4,020 msg/s | [publisher gate](docs/publisher-gate-results.txt) |
| Peak memory, 32 producers, median | **11.1 MiB** (4x less) | 43.6 MiB | [publisher gate](docs/publisher-gate-results.txt) |
| Runtime dependencies | **none** | NATS server and client | [go.mod](go.mod) |

Synchronous, fsync-backed publishes of 512-byte records to one topic, five alternating trials per point, on shared Linux AMD64 with an overlay filesystem and `GOMAXPROCS=2`. Medians are in [the table](docs/publisher-gate.md); the chart shows every trial. Dostoevsky reopens much more slowly: it replays its whole journal when it opens (that run did not profile where the time goes), and on the ARM64 gate 16,000 records took about 200 ms against 14.5 to 16.9 ms for JetStream (see [reopen time](docs/publisher-gate.md)). The table and chart here are from the AMD64 run; the ARM64 run of the same gate is in [publisher-gate.md](docs/publisher-gate.md), and no macOS numbers are published. Reported percentiles from the newer benchmark receipts are upper bounds, at most 1% above the true value (the upper edge of a 1% histogram bin) for latencies from 1 microsecond to about 6.5 hours; outside that range the bound does not hold; older receipts use the exact sample value, and the two are never drawn in one chart.

<p align="center">
<img src="docs/img/throughput.svg" alt="Median messages per second at 1, 8 and 32 producers: Dostoevsky 4,005, 13,252 and 36,422; embedded JetStream 3,185, 3,384 and 4,020.">
</p>

<p align="center">
<img src="docs/img/memory.svg" alt="Peak memory in the publisher gate: at 32 producers the median is 11.1 MiB for Dostoevsky and 43.6 MiB for embedded JetStream.">
</p>

## Status

| Piece | State on 28 November 2026 |
|---|---|
| Embedded Go library | on `main` |
| HTTP gateway; Python, JavaScript/TypeScript, Java and Rust HTTP clients | on `main` |
| [Wire protocol v1](docs/wire-v1.md) (draft) and its Go codec | on `main` |
| Native protocol server (`dostoevsky-server`) | on `main` |
| Native clients: JavaScript/TypeScript, Python, Rust, Java (preview) | on `main` |
| [Segmented storage](docs/segmented-recovery.md) | on `main`, opt-in; not the default |
| [Embedded workflows](docs/workflow-lifecycle.md) | on `main`, experimental; not a supported API |

## Embed it in Go

Go 1.22 or later; the module has no dependencies outside the standard library.

Inside this repository `go.mod` names `toolchain go1.27.0`. Under automatic toolchain selection a newer Go is used as it is; an older one (1.22 to 1.26) switches to an installed or cached go1.27.0, or downloads it where it can, so commands that run offline (`make test`, `make verify`) need it already there when the local Go is older. Only `scripts/release.sh` (`make release`) requires exactly go1.27.0. Applications that import the library need only Go 1.22 or later.

```sh
go get github.com/rodriveracom/dostoevsky@latest
```

Publish an event and fold it into durable state. `dir` is any writable directory and `ctx` ends the fold, which otherwise waits for more events:

<!-- quickstart:begin -->
```go
node, err := dostoevsky.Open(dir, dostoevsky.Config{Node: "app", Nodes: []string{"app"}, Topics: map[string]int{"orders": 1}})
if err != nil {
	panic(err)
}
defer node.Close()
rec, err := node.Publish(ctx, "orders", dostoevsky.Message{ID: "order-1", Value: []byte("paid")})
if err != nil {
	panic(err)
}
paid := 0
// Fold commits its state and the input offset together, then waits for more events.
_ = dostoevsky.Fold(ctx, node, rec.Partition, "paid", 0, func(_ context.Context, n int, _ dostoevsky.Record) (int, error) {
	paid = n + 1
	return paid, nil
})
fmt.Println("paid events:", paid)
```
<!-- quickstart:end -->

The producer ID makes a retried publish idempotent, and the fold's committed state and offset survive a restart. The test `Example_quickstart` compiles and runs exactly this code, and `TestQuickstartMatchesREADME` fails if the README copy drifts.

Next: the [getting started guide](docs/getting-started.md) and [using the library](docs/library.md): concepts, examples, task queues, batching and backups.

## Limits

* Each partition has **one durable copy**. An offline owner makes its partitions unavailable, and disk loss needs a backup. There is no replication, automatic failover or automatic retention.
* History stays until an application calls `Retain`. With the default storage, disk use, restart time and index memory grow with it.
* For large retained histories, the opt-in segmented store loads a checkpoint and replays only the active tail; the [storage guide](docs/segmented-recovery.md) covers migration, verification and rollback.
* Values are limited to 1 MiB and keys to 4096 bytes.
* The gateway token grants access to every topic. [Read this before exposing the gateway](docs/clients.md#security-read-this-before-exposing-the-gateway).

The full list, with retention, backups and deployment: [operating Dostoevsky](docs/operating.md).

### High-cardinality workloads

Go consumers can use `sketch.HotTopics` to rank recent activity with a fixed resident budget. Segmented nodes can enable frequency-based cache admission for historical producer-ID retries. See the [usage examples and benchmark results](benchmarks/admission/README.md).

### Embedded workflows (experimental)

Use a dedicated segmented directory for durable sequential activities. The [workflow guide](docs/workflow-lifecycle.md) covers leases, retries, history, crash behavior and the release boundary.

## Documentation

[Getting started](docs/getting-started.md) · [Client guide](docs/clients.md) · [Using the library](docs/library.md) · [Operating](docs/operating.md) · [How it works](docs/how-it-works.md) · [Integrations](docs/integrations.md) · [Changelog](CHANGELOG.md)

## Contribute

Open an issue describing the problem, with a failing test when you can. For a change, fork the repository, branch, and run `make verify` (format, vet, tests, race detector, example build) before opening a pull request. Keep changes small and focused, and add or update tests and the CHANGELOG. Contributions are accepted under the MIT license.
