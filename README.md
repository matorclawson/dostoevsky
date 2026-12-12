# Dostoevsky

<p>
<a href="rust/README.md"><img alt="Engine: Rust" src="https://img.shields.io/badge/engine-Rust-dea584"></a>
<a href="#proof-not-promises"><img alt="Conformance: 176 of 176" src="https://img.shields.io/badge/conformance-176%2F176-brightgreen"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
<a href="https://github.com/rodriveracom/dostoevsky/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/rodriveracom/dostoevsky?include_prereleases"></a>
</p>

**Once Dostoevsky says yes, the record is on disk: a durable streaming server, rebuilt in Rust and checked byte for byte against the Go original.**

<p align="center">
<img src="docs/img/quickstart.svg" alt="Terminal: the Rust gateway is built, a job is published and read, the gateway is killed with SIGKILL and restarted, and publishing the same ID again returns the same offset.">
</p>

<sub>A real run, not a mock-up: <code>scripts/readme_capture.py</code> runs the quick start below, kills the gateway itself and fails if the retry gets a new offset.</sub>

## Quick start

On Linux or macOS with [rustup](https://rustup.rs), Python 3.10+, Git and Make. The first build downloads the pinned Rust toolchain if you do not have it.

```sh
git clone https://github.com/rodriveracom/dostoevsky.git && cd dostoevsky
make rust-build
export DOSTOEVSKY_TOKEN=$(.dev/bin/dostoevsky-gateway-rust -gen-token)   # keep it secret
make rust-gateway &            # wait for the "listening" line
```

Publish and read:

```sh
export PYTHONPATH=clients/python
make dev-client-python        # publishes a job, reads it back, saves a checkpoint
PY='import os; from dostoevsky_client import Client; c = Client("http://127.0.0.1:8787", os.environ["DOSTOEVSKY_TOKEN"])'
python3 -c "$PY; print(c.publish('jobs', b'paid', id='order-1'))"
```

Now force-kill the gateway and start it again:

```sh
kill -9 '%?rust-gateway'
make rust-gateway &            # wait for the "listening" line again
```

Publish the same thing once more, then read it:

```sh
python3 -c "$PY; print(c.publish('jobs', b'paid', id='order-1'))"   # the same offset as before
python3 -c "$PY; print(c.read('jobs', 0, 1).value)"                 # b'paid'
```

The record survived, and the retry did not create a second one. Stop the gateway with `kill '%?rust-gateway'`.

Next: [clients for Python, JavaScript, TypeScript, Java and Rust](docs/clients.md) · [glossary](docs/glossary.md)

## What makes it different

* **Acknowledged means synced.** A publish returns only after the journal is on disk. Concurrent writers share a sync.
* **Retries are safe.** A retry with the same key, producer ID and value returns the original offset, until retention removes the record.
* **State and offset commit together.** A consumer's checkpoint and its processor state are one journal entry.
* **Little to trust.** The Rust store uses no outside crate. The server and gateway add `subtle`, for constant-time comparison, and `rustls`, for TLS, with what `rustls` itself needs. [Every outside crate is listed with its reason](rust/DEPS.md).
* **Two engines that check each other.** The Go engine is the reference. The Rust engine has to match it.

## Proof, not promises

A rewrite is easy to claim. This one is tested by running both engines on the same inputs and comparing what comes out:

| Check | What is compared | Result |
|---|---|---:|
| [Differential](rust/differential/README.md) | the same requests to both engines: the files they write and every reply, byte for byte | 42 comparisons, 0 different |
| Conformance | script cases, crashes and damaged files among them, with each engine opening the other's data | 176 of 176 pass |
| Command-line tools | exit status, output and files of the repair and storage tools | 275 command lines, 0 different |
| Wire server | the same bytes sent to both servers | 40 cases, 0 different |
| HTTP gateway | the same HTTP requests to both gateways | 75 cases, 0 different |

These are the cases listed, not a proof for every possible input. The output of each run is committed under [`rust/receipts`](rust/receipts), and you can run it yourself (this needs Go 1.27 too):

```sh
make conformance-rust differential tools-compare server-compare gateway-compare
```

Where the port keeps a Go quirk on purpose, or has to differ, it is written down in the [port notes](rust/PORT-NOTES.md). They are a good read if you like the places where two languages disagree about JSON, file renames or threads.

## How it works

<p align="center">
<img src="docs/img/architecture.svg" alt="Producers feed a group commit queue, which writes checksummed frames to the journal with one fdatasync per group before acknowledging. Consumer groups commit state and offset together. A notifier wakes subscribers.">
</p>

Both engines follow this design and read each other's files. More: [how it works](docs/how-it-works.md) · [wire protocol](docs/wire-v1.md) · [Rust crate layout](rust/README.md#crates)

## Status and roadmap

| Piece | Rust | Go |
|---|---|---|
| Storage engine, retention, backup, repair | yes | yes |
| Workflow store (experimental) | yes | yes |
| Wire server and HTTP gateway | yes, with TLS | yes, with TLS |
| Use it inside your own program | as a crate, from this repository | as a Go module |
| Use it in process from another language | [Python](rust/crates/dostoevsky-py/README.md) and [Node](docs/node.md), built from this repository | none |
| WebAssembly | frame format and wire codec, no store | none |

Next for the Rust engine: measurements against other engines. No package is on PyPI, npm or crates.io yet.

**Performance:** every speed benchmark in [docs/benchmarks.md](docs/benchmarks.md) was measured on the Go engine, including the runs where it loses to Redis.

**Choose something else if** you need replication or automatic failover (each partition has one durable copy), or a proven throughput lead over Redis Streams.

## Embed it in Go

The Go engine is also a library, with no dependencies outside the standard library (Go 1.22+).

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

[Getting started](docs/getting-started.md) · [Client guide](docs/clients.md) · [Using the library](docs/library.md) · [Operating](docs/operating.md) · [How it works](docs/how-it-works.md) · [Benchmarks](docs/benchmarks.md) · [Integrations](docs/integrations.md) · [Changelog](CHANGELOG.md)

## Contribute

Contributions are welcome, and having two engines makes them unusually safe to try: if your Rust change behaves differently from Go, a command tells you.

```sh
make rust-check     # Rust format, lints as errors, tests
make rust-verify    # the above, and every comparison with Go (needs Go; the differential runs on Linux)
make verify         # all of it, the Go tests included
```

Good places to start:

* **Replace the hand-written SHA-256** in `dostoevsky-format` with the `sha2` crate ([why it is there](rust/DEPS.md)).
* **Run every client against the Rust gateway** (`make gateway-clients`) and report anything that differs.
* **Break it.** Add a crash or corruption case to the [conformance suite](cmd/dost-conform/README.md); both engines have to pass it.

Open an issue describing the problem, with a failing test when you can. For a change, fork, branch, run `make verify` and open a pull request. Keep changes small, and add tests and a CHANGELOG line. Contributions are accepted under the MIT license.
