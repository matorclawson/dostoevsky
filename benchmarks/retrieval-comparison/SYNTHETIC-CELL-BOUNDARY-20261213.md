# Synthetic cell measurement boundary

Status: requirement for a future harness, not permission to run a cell. The
independent guard, launch binding and fail-closed controls remain unapproved.

At driver commit `4a0e6e18`, `cell` retains the multi-query diagnostics while
`receipt_bytes` constructs a complete byte vector and the driver hashes it before
printing the receipt. The peak can therefore occur after retrieval, including
during serialization, hashing, store close or output. This is source analysis,
not a measured peak and not a bound on allocation.

A whole-cell measurement must start before launching the cell process and end
only after it and its descendants have terminated and their exit and receipt
have been checked. Include the entire driver lifetime, including store open,
retrieval, receipt serialization and hashing, close and output. Capture a fresh,
independently observed cgroup peak for each cell, with the cgroup identity and
resource limits tied to the trusted invocation; retain the raw reading, units,
collection method and interval and disclose any harness overhead included in the
scope. A periodic sample alone is not proof of the peak. Missing, stale,
ambiguous or unreadable peak evidence makes the cell invalid, never zero.
Do not call this a retrieval-only or index-only peak.

On 14 December 2026 a read-only tests-04 SSH check found the session
`memory.peak` reported as a regular file, mode 0644, with decimal bytes
`11075584` followed by LF. This point-in-time observation is consistent with
the diagnostic parser's expected format; it is neither a fresh cell peak nor
evidence of invocation binding, resource limits or complete lifetime coverage.

Before any setup or cell, independently establish and test launch identity,
resource limits, disk-floor enforcement, failure handling, process-tree cleanup,
receipt validation and sealed evidence binding. A syntactically valid receipt
or successful process exit alone does not authorize or validate a measurement.

## Candidate source inputs for build binding

At product commit `4a0e6e1878a62236818056b75e81231c865c9aa8`, the Git blob
for `rust/crates/dostoevsky-memory/examples/synthetic_resource_fixture.rs` is
`5d9cd2f3e854bcbfe5dd2dd1a2983bc919a38724`; the source bytes have SHA-256
`6b400bb4ac0c303d4f8e1b5ec7bf147ec5bd118d8ab94e8806b84ce9e7d13923`.
The same commit's `rust/Cargo.lock` has SHA-256
`7a37385bb6f5f97327f5bd625e5b8d752ec03b49ea970f491e1dd3911ac33a45`.
These were calculated from local Git objects on 14 December 2026. They identify
candidate inputs, not their provenance or a complete build: other source files,
toolchain and dependencies also affect the executable. The trusted harness must
bind a verified complete source tree and build environment to the executable
actually launched and to its captured receipts. No build or cell was run here.

The candidate commit's root Git tree object is
`4ee454af57d5d7736d61f8130d72de3dcf240ab9`. A local `git archive --format=tar`
of that commit produced SHA-256
`36835d75e99f623157f64d98850d6d132d248f540cdf8e80e16a819577f51398`;
`git ls-tree -r` reported no gitlinks, `.gitmodules` or `.gitattributes` in
the tree. The tree identifies tracked repository content, and the digest
identifies that particular archive output. Neither proves trusted source
provenance, the contents or cleanliness of a later extracted build directory,
external dependencies, toolchain identity, or the binary actually launched.
The future build harness must independently verify and bind all of those, and
must not treat these candidate identifiers as admission evidence.

At the same commit, `rust/rust-toolchain.toml` selects Rust `1.97.0`, with
`rustfmt` and `clippy`, and has SHA-256
`58f610c3f641850637b5c9d912ada2f6cdeabaeeaa716af31e549a0d675372b6`.
`rust/.cargo/config.toml` sets `target-dir = "../.dev/rust-target"` and has
SHA-256 `94c89bce0320f67d93f59809ef031733b53f9724d7c60b599b9403f64d98777b`.
A future gate build must set and verify a target directory inside its permitted
job area, rather than assuming the source default satisfies host layout, and
capture actual compiler, Cargo, target, linker, environment, dependency and
build-input identities. The requested release is not a verified toolchain
artifact; these file hashes do not prove what a build used. No build was run.
