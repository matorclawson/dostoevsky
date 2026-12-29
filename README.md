# Dostoevsky: streaming, memory and workflows in Rust

[![MIT license](https://img.shields.io/badge/license-MIT-blue)](LICENSE) [![Latest release](https://img.shields.io/github/v/release/rodriveracom/dostoevsky?include_prereleases)](https://github.com/rodriveracom/dostoevsky/releases)

Dostoevsky has three parts:

- **Streaming log:** a single-node durable log for applications that need synced writes and idempotent retries. [Try the log](#rust-quick-start).
- **Dostoevsky-mem:** versioned records and lexical search for coding agents. [Try memory](#dostoevsky-mem-for-coding-agents).
- **Dostoevsky-workflows:** an experimental embedded store for Rust applications coordinating sequential activities and signal waits. [Try workflows](#dostoevsky-workflows-for-rust-applications).

## 30-second Rust streaming demo

This recording shows a publish, a forced server crash, a restart and a retry returning the same offset.

![Recorded terminal session showing publish, crash, restart and retry at the same offset](docs/img/quickstart.svg)

## Why the Rust log is different

- **Acknowledged means synced:** a successful publish follows a journal sync; concurrent writes can share a sync.
- **Retry with the same identity:** publishing the same key, producer ID and value returns the original offset while the record remains retained.
- **Commit progress with state:** a consumer checkpoint and its processor state are stored together in one journal entry.

## Rust quick start

On Linux or macOS, install [Rust through rustup](https://rustup.rs), Python 3.10+, Git and Make. Then run:

```sh
git clone https://github.com/rodriveracom/dostoevsky.git
cd dostoevsky
python3 scripts/readme_demo.py
```

The first run builds the Rust gateway and may download the pinned toolchain. The demo uses port 8787 and `.dev/client-data`; it refuses to run if either is already in use. It force-kills and restarts its own gateway, checks the retry offset and reads the saved value. For application setup and clients, see the [client guide](docs/clients.md).

## Compare streaming systems

| System | Fit and trade-offs |
|---|---|
| Dostoevsky | A single-node job queue or payment event log: sync before acknowledgement and retry by producer ID, with one durable copy. |
| [Redis Streams](https://redis.io/docs/latest/develop/data-types/streams/) | Streams within Redis; persistence policy controls disk sync, and replication is asynchronous. |
| [Apache Kafka](https://kafka.apache.org/documentation/) | Distributed streaming with replicated partitions and producer idempotence; acknowledgement policy is configurable. |
| [NATS JetStream](https://docs.nats.io/concepts/jetstream) | NATS streaming with configurable disk or memory storage, replication and a duplicate window. |

## Rust streaming architecture

![Producers enter a group commit queue; checksummed journal frames are synced before acknowledgement, and consumers commit state with their offset](docs/img/architecture.svg)

## Streaming clients

Connect with [Python, JavaScript, TypeScript, Java or Rust](docs/clients.md). With a running gateway, its token in `DOSTOEVSKY_TOKEN`, and the Python client installed:

```python
import os
from dostoevsky_client import Client
c = Client("http://127.0.0.1:8787", os.environ["DOSTOEVSKY_TOKEN"])
ack = c.publish("jobs", b"paid", id="order-1")
print(c.read("jobs", ack.partition, ack.offset).value)
```

## Benchmarks

Ranked search over 5,183 documents (SciFact) in an encrypted compartment: time for a new process to open the store and answer its first query. 24 processes per format, on shared machines, run by the project's own agents only. The chart shows macOS (Apple M4 Max, commit `6a1217d0`); Linux aarch64 (`fa15930c`) is slower.

![Median and 95th percentile time to open a compartment and answer the first query, default and paged formats](docs/img/ranked-open.svg)

| Format | macOS median / p95 | Under 15 ms | Linux median / p95 | Under 15 ms |
|---|---:|---:|---:|---:|
| default | 23.0 / 23.8 ms | 0 of 24 | 77.8 / 95.1 ms | 0 of 24 |
| paged (opt-in) | 13.5 / 14.6 ms | 24 of 24 | 30.9 / 37.8 ms | 0 of 24 |

The paged format is slower on the first pass over new queries. Compartments are a build feature (`sdk18`), not part of the published Python wheel. [Method, raw rows and how to reproduce](BENCHMARKS.md).

## Dostoevsky-mem for coding agents

Dostoevsky Memory stores and searches records for coding agents, with a CLI and read-only MCP server. From the repository root, try a local store:

```sh
cargo build --manifest-path rust/Cargo.toml --release --locked -p dostoevsky-cli --bin dostoevsky
printf 'build failed in parser\n' | rust/target/release/dostoevsky mem spill --store .dev/memory-demo --tool build --session demo --threshold 1
rust/target/release/dostoevsky mem search parser --store .dev/memory-demo
```

The CLI also supports exact record reads and revision chains; the read-only MCP server exposes memory to agents. See the [memory agent quickstart](docs/memory-agent-quickstart.md), [CLI reference](rust/crates/dostoevsky-memory/README.md), and the qualified [BrowseComp-Plus retrieval comparison with Lucene](docs/benchmarks.md#retrieval-dostoevsky-mem-and-lucene-on-browsecomp-plus).

## Dostoevsky-workflows for Rust applications

The experimental embedded workflow store records sequential activities and signal waits in a dedicated directory. From a repository checkout, run a single activity and reopen its history:

```sh
mkdir -p .dev
cargo build --manifest-path rust/Cargo.toml --locked -p dostoevsky-workflow --example quickstart
cargo run --manifest-path rust/Cargo.toml --locked -p dostoevsky-workflow --example quickstart -- .dev/workflow-demo
```

The example requires a new directory. Workers must make external effects idempotent; an effect may be repeated. See the [Rust workflow quickstart](docs/workflows-rust-quickstart.md) for scope and source.

## Rust log limits

- Each partition has one durable copy; there is no replication or automatic failover. Disk loss requires a backup.
- Retention is application-controlled; retained history consumes disk and can increase recovery time and index memory. See [segmented recovery](docs/segmented-recovery.md).
- Values are limited to 1 MiB and keys to 4096 bytes.
- A gateway token grants access to every topic. Read the [gateway security guidance](docs/clients.md#security-read-this-before-exposing-the-gateway) before exposure.

## Rust streaming log documentation

[Getting started](docs/getting-started.md) · [Clients](docs/clients.md) · [Operating](docs/operating.md) · [How it works](docs/how-it-works.md) · [Wire protocol](docs/wire-v1.md) · [Rust crates](rust/README.md) · [Benchmarks](BENCHMARKS.md) · [Changelog](CHANGELOG.md)

Run `make rust-check` for Rust formatting, linting and tests, or `make verify` for the complete checks. See the [conformance contracts](contracts/v1/README.md).

## Contribute to the Rust log

Run `make rust-verify` before opening a pull request. Add a failing test when possible; the [contracts](contracts/v1/README.md) describe the external behavior.
