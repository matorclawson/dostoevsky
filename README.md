# Dostoevsky

<p>
<a href="rust/README.md"><img alt="Engine: Rust" src="https://img.shields.io/badge/engine-Rust-dea584"></a>
<a href="#proof-not-promises"><img alt="Historical cross-engine conformance: 176 of 176" src="https://img.shields.io/badge/historical_conformance-176%2F176-brightgreen"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
<a href="https://github.com/rodriveracom/dostoevsky/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/rodriveracom/dostoevsky?include_prereleases"></a>
</p>

**Once Dostoevsky says yes, the record is on disk: a durable streaming server built in Rust.**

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
* **Tested from outside.** Engine, wire and server contracts exercise the Rust implementation.

## Proof, not promises

The Rust engine is checked by workspace tests, engine conformance, wire and server contracts, and client interoperability. Run them with `make rust-verify` (Rust, Python 3.10+ and OpenSSL).

Earlier cross-engine comparisons are historical evidence, preserved in [`rust/receipts`](rust/receipts); they are not run by the current verification targets.

## How it works

<p align="center">
<img src="docs/img/architecture.svg" alt="Producers feed a group commit queue, which writes checksummed frames to the journal with one fdatasync per group before acknowledging. Consumer groups commit state and offset together. A notifier wakes subscribers.">
</p>

The Rust engine follows this design. More: [how it works](docs/how-it-works.md) · [wire protocol](docs/wire-v1.md) · [Rust crate layout](rust/README.md#crates)

## Status and roadmap

| Piece | Status |
|---|---|
| Storage, retention, backup and repair | Rust |
| Workflow store | Rust, experimental |
| Wire server and HTTP gateway | Rust, with TLS |
| In-process bindings | Python and Node |
| WebAssembly | Frame format and wire codec |

Historical speed benchmarks in [docs/benchmarks.md](docs/benchmarks.md) identify the engine measured.

**Choose something else if** you need replication or automatic failover (each partition has one durable copy), or a proven throughput lead over Redis Streams.

## Clients and embedding

Use the [client guide](docs/clients.md) to connect to the Rust gateway. Rust applications can use the workspace crates; Python and Node bindings are documented in [rust/README.md](rust/README.md).

## Limits

* Each partition has **one durable copy**. An offline owner makes its partitions unavailable, and disk loss needs a backup. There is no replication, automatic failover or automatic retention.
* History stays until an application calls `Retain`. With the default storage, disk use, restart time and index memory grow with it.
* For large retained histories, the opt-in segmented store loads a checkpoint and replays only the active tail; the [storage guide](docs/segmented-recovery.md) covers migration, verification and rollback.
* Values are limited to 1 MiB and keys to 4096 bytes.
* The gateway token grants access to every topic. [Read this before exposing the gateway](docs/clients.md#security-read-this-before-exposing-the-gateway).

The full list, with retention, backups and deployment: [operating Dostoevsky](docs/operating.md).

## Documentation

[Getting started](docs/getting-started.md) · [Client guide](docs/clients.md) · [Using the library](docs/library.md) · [Operating](docs/operating.md) · [How it works](docs/how-it-works.md) · [Benchmarks](docs/benchmarks.md) · [Integrations](docs/integrations.md) · [Changelog](CHANGELOG.md)

## Contribute

Contributions are welcome. Run the Rust workspace and external contracts before opening a pull request:

```sh
make rust-check
make rust-verify
make verify
```

Add a failing test when possible. The contract cases live under [contracts/v1](contracts/v1/README.md).
