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
| `cc` | =1.11.3 | 2026-11-20 | MIT OR Apache-2.0 | <https://crates.io/crates/cc/1.11.3> | needed by `ring` |
| `cfg-if` | =1.0.5 | 2026-09-16 | MIT OR Apache-2.0 | <https://crates.io/crates/cfg-if/1.0.5> | needed by `getrandom`, `ring` |
| `find-msvc-tools` | =0.1.15 | 2026-10-19 | MIT OR Apache-2.0 | <https://crates.io/crates/find-msvc-tools/0.1.15> | needed by `cc` |
| `getrandom` | =0.2.17 | 2026-01-11 | MIT OR Apache-2.0 | <https://crates.io/crates/getrandom/0.2.17> | needed by `ring` |
| `libc` | =0.2.191 | 2026-10-16 | MIT OR Apache-2.0 | <https://crates.io/crates/libc/0.2.191> | needed by `getrandom`, `ring` |
| `once_cell` | =1.21.4 | 2026-03-12 | MIT OR Apache-2.0 | <https://crates.io/crates/once_cell/1.21.4> | needed by `rustls` |
| `ring` | =0.17.14 | 2025-03-11 | Apache-2.0 AND ISC | <https://crates.io/crates/ring/0.17.14> | the arithmetic under `rustls`; also named by the server crate's tests, which make a key and sign a certificate |
| `rustls` | =0.23.46 | 2026-10-14 | Apache-2.0 OR ISC OR MIT | <https://crates.io/crates/rustls/0.23.46> | TLS 1.2 and 1.3 for the connections the server and the gateway accept, where Go uses `crypto/tls`. Default features off; `std`, `tls12`, `ring` |
| `rustls-pki-types` | =1.16.0 | 2026-11-10 | MIT OR Apache-2.0 | <https://crates.io/crates/rustls-pki-types/1.16.0> | the types of certificates and keys, and the PEM reader, for `rustls` |
| `rustls-webpki` | =0.103.17 | 2026-11-12 | ISC | <https://crates.io/crates/rustls-webpki/0.103.17> | certificate checks, for `rustls` |
| `shlex` | =2.0.1 | 2026-05-17 | MIT OR Apache-2.0 | <https://crates.io/crates/shlex/2.0.1> | needed by `cc` |
| `untrusted` | =0.9.0 | 2021-07-13 | ISC | <https://crates.io/crates/untrusted/0.9.0> | needed by `ring`, `rustls-webpki` |
| `wasi` | =0.11.1+wasi-snapshot-preview1 | 2025-06-10 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | <https://crates.io/crates/wasi/0.11.1+wasi-snapshot-preview1> | needed by `getrandom`; in the lock file for other systems, not built on Linux or macOS |
| `windows-sys` | =0.52.0 | 2023-11-15 | MIT OR Apache-2.0 | <https://crates.io/crates/windows-sys/0.52.0> | needed by `ring`; in the lock file for other systems, not built on Linux or macOS |
| `windows-targets` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows-targets/0.52.6> | needed by `windows-sys`; in the lock file for other systems, not built on Linux or macOS |
| `windows_aarch64_gnullvm` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_aarch64_gnullvm/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_aarch64_msvc` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_aarch64_msvc/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_i686_gnu` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_i686_gnu/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_i686_gnullvm` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_i686_gnullvm/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_i686_msvc` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_i686_msvc/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_x86_64_gnu` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_x86_64_gnu/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_x86_64_gnullvm` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_x86_64_gnullvm/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `windows_x86_64_msvc` | =0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | <https://crates.io/crates/windows_x86_64_msvc/0.52.6> | needed by `windows-targets`; in the lock file for other systems, not built on Linux or macOS |
| `zeroize` | =1.9.2 | 2026-11-17 | Apache-2.0 OR MIT | <https://crates.io/crates/zeroize/1.9.2> | needed by `rustls`, `rustls-pki-types` |

`rustls` is named by the server crate and `ring` by its tests; the others come with them, and `rustls` uses `subtle`
too. Each was at least 14 days old on 2026-12-05, when the list was pinned, and each archive is checked against the
checksum crates.io gives, which `Cargo.lock` holds.

The Python binding (`dostoevsky-py`) is built on `pyo3`, with its default features off and three on: `macros`,
`abi3-py310` (one build for every CPython from 3.10 on) and `extension-module` (the library is not linked to an
interpreter). `pyo3` brings twelve crates: the ten below it, and `libc` and `once_cell`, which the crates of TLS bring
too. Nine of the twelve run only while the crate is compiled (the build scripts and the procedural macros) and no code
of theirs is in the module. No other crate of the workspace depends on `pyo3` or on the ten.

| Crate | Version | Released | License | Registry | Why |
| --- | --- | --- | --- | --- | --- |
| `pyo3` | =0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3/0.30.1> | the Python module: classes, argument conversion, exceptions, releasing the interpreter around a call |
| `pyo3-ffi` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-ffi/0.30.1> | `pyo3`'s declarations of Python's C interface |
| `pyo3-build-config` | =0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-build-config/0.30.1> | build time: `pyo3`'s build scripts, and ours for the link arguments an extension module needs on macOS |
| `pyo3-macros` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-macros/0.30.1> | build time: `#[pyclass]`, `#[pymethods]`, `#[pyfunction]`, `#[pymodule]` |
| `pyo3-macros-backend` | 0.30.1 | 2026-10-14 | MIT OR Apache-2.0 | <https://crates.io/crates/pyo3-macros-backend/0.30.1> | build time: the code behind those macros |
| `target-lexicon` | 0.13.6 | 2026-11-13 | Apache-2.0 WITH LLVM-exception | <https://crates.io/crates/target-lexicon/0.13.6> | build time: `pyo3-build-config` reads the target with it |
| `proc-macro2` | 1.0.107 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/proc-macro2/1.0.107> | build time: the macros |
| `quote` | 1.0.47 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/quote/1.0.47> | build time: the macros |
| `syn` | 3.0.10 | 2026-11-09 | MIT OR Apache-2.0 | <https://crates.io/crates/syn/3.0.10> | build time: the macros |
| `heck` | 0.5.0 | 2024-03-12 | MIT OR Apache-2.0 | <https://crates.io/crates/heck/0.5.0> | build time: the macros |
| `unicode-ident` | 1.0.27 | 2026-10-12 | (MIT OR Apache-2.0) AND Unicode-3.0 | <https://crates.io/crates/unicode-ident/1.0.27> | build time: `proc-macro2` |

Also used by `pyo3`: `libc` (C types, for `pyo3` and `pyo3-ffi`) and `once_cell` (its values made once), listed above
with the crates of TLS.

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
| Node-API declarations | `dostoevsky-node::napi` | The interface is C, small and does not change; `napi` and `napi-derive` would bring a procedural macro and its dependencies for 22 declarations |
| WebAssembly exports | `dostoevsky-wasm` | Plain C exports over the module's memory need no glue; `wasm-bindgen` would add a build step and a generated file for fourteen functions |
| SHA-256 | `dostoevsky-format::sha256` | **Temporary.** `sha2` replaces it as soon as a registry can be reached. Until then it is checked against the standard vectors and 200 digests from another implementation |
