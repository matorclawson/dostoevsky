# Dostoevsky: a durable streaming log in Rust

Dostoevsky is a single-node durable streaming log and event store server in Rust for applications that need acknowledged writes synced to disk, idempotent retries, and consumer state committed together with its offset.

## 30-second Rust streaming demo

This recording shows a publish, a forced server crash, a restart and a retry returning the same offset.

![Recorded terminal session showing publish, crash, restart and retry at the same offset](docs/img/quickstart.svg)

## Why this Rust durable log is different

- **Acknowledged means synced:** a successful publish follows a journal sync; concurrent writes can share a sync.
- **Retry with the same identity:** publishing the same key, producer ID and value returns the original offset while the record remains retained.
- **Commit progress with state:** a consumer checkpoint and its processor state are stored together in one journal entry.

## Quick start with the Rust streaming server

On Linux or macOS, install [Rust through rustup](https://rustup.rs), Python 3.10+, Git and Make. Then run:

```sh
git clone https://github.com/rodriveracom/dostoevsky.git
cd dostoevsky
python3 scripts/readme_demo.py
```

The first run builds the Rust gateway and may download the pinned toolchain. The demo uses port 8787 and `.dev/client-data`; it refuses to run if either is already in use. It force-kills and restarts its own gateway, checks the retry offset and reads the saved value. For application setup and clients, see the [client guide](docs/clients.md).

## Rust durable log compared with streaming alternatives

| System | When it fits |
|---|---|
| Dostoevsky | A single durable copy is sufficient and the application wants synced acknowledgements, retry identity and state with its offset. |
| [Redis Streams](https://redis.io/docs/latest/develop/data-types/streams/) | Streams alongside Redis data structures; persistence and replication follow Redis configuration. |
| [Apache Kafka](https://kafka.apache.org/documentation/) | A distributed event streaming platform with replicated partitions. |
| [NATS JetStream](https://docs.nats.io/concepts/jetstream) | NATS messaging with configurable stream storage and replication. |

## Rust streaming log limits

- Each partition has one durable copy; there is no replication or automatic failover. Disk loss requires a backup.
- Retention is application-controlled; retained history consumes disk and can increase recovery time and index memory. See [segmented recovery](docs/segmented-recovery.md).
- Values are limited to 1 MiB and keys to 4096 bytes.
- A gateway token grants access to every topic. Read the [gateway security guidance](docs/clients.md#security-read-this-before-exposing-the-gateway) before exposure.

## Rust streaming log documentation

[Getting started](docs/getting-started.md) · [Clients](docs/clients.md) · [Operating](docs/operating.md) · [How it works](docs/how-it-works.md) · [Wire protocol](docs/wire-v1.md) · [Rust crates](rust/README.md) · [Benchmarks](docs/benchmarks.md) · [Changelog](CHANGELOG.md)

Run `make rust-check` for Rust formatting, linting and tests, or `make verify` for the complete checks. See the [conformance contracts](contracts/v1/README.md).
