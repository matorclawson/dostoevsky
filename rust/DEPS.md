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

Memory uses the workspace's storage node, SHA-256 implementation, and JSON encoder. Its put and ids commands add no registry packages.

Everything else builds from the standard library and the workspace's own crates.

## Expected, not yet added

No version has been chosen for any of these and no age has been checked. Each is added, with its version, link and
release date, when it is first needed.

| Crate | Needed for | First row |
| --- | --- | ---: |
| `sha2` | SHA-256 in the wire handshake, the test seam and the workflow log's witness; replaces `dostoevsky-format::sha256` | now |
| `rustls` 0.23 with `ring`, default features off (`std`, `tls12`, `ring`) | TLS in the server and the gateway | its own row, before cutover; decided, not added |
| `pyo3` | the Python binding | 14 |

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
