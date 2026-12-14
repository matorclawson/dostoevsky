# Embedded workflows in Rust

The experimental workflow store is for Rust applications coordinating durable sequential activities and signal waits. It owns a dedicated segmented directory and runs in your process. It is not a network workflow service or a released client package.

From a repository checkout, run the example in a new directory:

```sh
mkdir -p .dev
cargo build --manifest-path rust/Cargo.toml --locked -p dostoevsky-workflow --example quickstart
cargo run --manifest-path rust/Cargo.toml --locked -p dostoevsky-workflow --example quickstart -- .dev/workflow-demo
```

The example refuses an existing directory. It registers a definition, starts a run, leases and finishes an activity, then reopens the store and reads its history. Choose a different new path to run it again. The example's source is [quickstart.rs](../rust/crates/dostoevsky-workflow/examples/quickstart.rs). Applications using the `dostoevsky` facade can enable its `workflow` feature and import `dostoevsky::workflow::store::{Store, Step}`.

An activity's external effect can happen more than once if a worker loses its lease or reply. Make effects idempotent and reconcile uncertain outcomes. The checked-in tests cover the store API; they do not establish production adoption, migration, or complete workflow-contract conformance. The older [workflow lifecycle guide](workflow-lifecycle.md) describes the historical Go implementation.
