# Dependencies

## Toolchain

`rust-toolchain.toml` pins **Rust 1.97.0** (`rustc 1.97.0 (2d8144b78 2026-07-07)`), with `rustfmt` and `clippy`. One
exact release makes the format and lint gates give the same answer everywhere. It was more than 14 days old when it was
pinned. A newer release is adopted by changing that file and this line together, after the lint gate passes with it.

`rustfmt.toml` sets the width to 120 columns, the width of the Go sources.

## Outside crates

Rule: every outside crate is listed here with its version, its registry link and the reason for it, and is at least 14
days old when it is pinned.

| Crate | Version | Released | License | Registry | Why |
| --- | --- | --- | --- | --- | --- |
| `subtle` | =2.6.1 | 2024-06-24 | BSD-3-Clause | <https://crates.io/crates/subtle/2.6.1> | the handshake's digest comparison in constant time, where Go uses `subtle.ConstantTimeCompare`. 2.6.0 is yanked and is not used |

The Python binding (`dostoevsky-py`) is built on `pyo3`, with its default features off and three on: `macros`,
`abi3-py310` (one build for every CPython from 3.10 on) and `extension-module` (the library is not linked to an
interpreter). `pyo3` brings the twelve crates below it. Nine of them run only while the crate is compiled (the build
scripts and the procedural macros) and no code of theirs is in the module. No other crate of the workspace depends on
any of the thirteen.

| Crate | Version | Released | License | Registry | Why |
| --- | --- | --- | --- | --- | --- |
| `pyo3` | =0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3/0.30.1> | the Python module: classes, argument conversion, exceptions, releasing the interpreter around a call |
| `pyo3-ffi` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-ffi/0.30.1> | `pyo3`'s declarations of Python's C interface |
| `pyo3-build-config` | =0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-build-config/0.30.1> | build time: `pyo3`'s build scripts, and ours for the link arguments an extension module needs on macOS |
| `pyo3-macros` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-macros/0.30.1> | build time: `#[pyclass]`, `#[pymethods]`, `#[pyfunction]`, `#[pymodule]` |
| `pyo3-macros-backend` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-macros-backend/0.30.1> | build time: the code behind those macros |
| `libc` | 0.2.191 | 2026-10-16 | MIT OR Apache-2.0 | <https://crates.io/crates/libc/0.2.191> | C types, for `pyo3` and `pyo3-ffi` |
| `once_cell` | 1.21.4 | 2026-03-12 | MIT OR Apache-2.0 | <https://crates.io/crates/once_cell/1.21.4> | `pyo3`'s values made once |
| `target-lexicon` | 0.13.6 | 2026-11-13 | Apache-2.0 WITH LLVM-exception | <https://crates.io/crates/target-lexicon/0.13.6> | build time: `pyo3-build-config` reads the target with it |
| `proc-macro2` | 1.0.107 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/proc-macro2/1.0.107> | build time: the macros |
| `quote` | 1.0.47 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/quote/1.0.47> | build time: the macros |
| `syn` | 3.0.10 | 2026-11-09 | MIT OR Apache-2.0 | <https://crates.io/crates/syn/3.0.10> | build time: the macros |
| `heck` | 0.5.0 | 2024-03-12 | MIT OR Apache-2.0 | <https://crates.io/crates/heck/0.5.0> | build time: the macros |
| `unicode-ident` | 1.0.27 | 2026-10-12 | (MIT OR Apache-2.0) AND Unicode-3.0 | <https://crates.io/crates/unicode-ident/1.0.27> | build time: `proc-macro2` |

`pyo3` and `pyo3-build-config` are pinned with `=` in the binding's manifest, and `pyo3` pins its own three with `=`.
The others are the versions `Cargo.lock` holds, each over 14 days old when it was locked (10 December 2026).
`portable-atomic` is named in `Cargo.lock` for targets without 64-bit atomic integers and is not compiled on any
target this workspace is built for. A build with a Python older than 3.10 on its path, or with none, still makes the
same module: `pyo3` then builds for the stable ABI without asking an interpreter.

Memory uses the workspace's storage node, SHA-256 implementation, and JSON encoder. Its put and ids commands add no registry packages.

Everything else builds from the standard library and the workspace's own crates.

## Expected, not yet added

No version has been chosen for any of these and no age has been checked. Each is added, with its version, link and
release date, when it is first needed.

| Crate | Needed for | First row |
| --- | --- | ---: |
| `sha2` | SHA-256 in the wire handshake, the test seam and the workflow log's witness; replaces `dostoevsky-format::sha256` | now |
| `rustls` 0.23 with `ring`, default features off (`std`, `tls12`, `ring`) | TLS in the server and the gateway | its own row, before cutover; decided, not added |
| `napi`, `napi-derive` | the Node addon | 14 |
| `wasm-bindgen` | WebAssembly builds of the two crates without I/O | 14 |

`tokio` was expected for the server's network I/O (row 11) and was not added: the server runs on threads and
blocking sockets of the standard library (`PORT-NOTES.md`, note 112).

## Own code where a crate would be usual

| Code | Where | Why |
| --- | --- | --- |
| JSON reader and writer | `dostoevsky-format::gojson` | The format is the output of Go's encoder, byte for byte, and what Go's decoder accepts |
| Reading times | `dostoevsky-format::gotime` | What Go's `Time.UnmarshalJSON` accepts is wider than RFC 3339 |
| base64 | `dostoevsky-format::base64` | Part of the same Go-compatible encoding |
| HTTP/1.1 server and client | `dostoevsky-server::http` | The gateway's answers are compared with Go's `net/http` byte for byte, the faults it answers itself among them; the server's threads and sockets were there (`PORT-NOTES.md`, note 120). `hyper` was not added |
| CRC-32C | `dostoevsky-format::crc32c` | Small, and uses the processor's instructions directly |
| SHA-256 | `dostoevsky-format::sha256` | **Temporary.** `sha2` replaces it as soon as a registry can be reached. Until then it is checked against the standard vectors and 200 digests from another implementation |
