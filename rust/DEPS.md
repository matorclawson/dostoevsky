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
| `itoa` | =1.0.19 | 2026-11-09 | MIT OR Apache-2.0 | <https://crates.io/crates/itoa/1.0.19> | JSON integer formatting |
| `memchr` | =2.8.3 | 2026-07-08 | Unlicense OR MIT | <https://crates.io/crates/memchr/2.8.3> | JSON byte scanning |
| `proc-macro2` | =1.0.107 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/proc-macro2/1.0.107> | derive token streams |
| `quote` | =1.0.47 | 2026-07-19 | MIT OR Apache-2.0 | <https://crates.io/crates/quote/1.0.47> | derive token generation |
| `serde` | =1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | <https://crates.io/crates/serde/1.0.229> | event serialization |
| `serde_core` | =1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | <https://crates.io/crates/serde_core/1.0.229> | serialization traits |
| `serde_derive` | =1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | <https://crates.io/crates/serde_derive/1.0.229> | wire type derives |
| `serde_json` | =1.0.154 | 2026-10-11 | MIT OR Apache-2.0 | <https://crates.io/crates/serde_json/1.0.154> | wire-contract test decoding |
| `syn` | =3.0.10 | 2026-11-09 | MIT OR Apache-2.0 | <https://crates.io/crates/syn/3.0.10> | derive input parsing |
| `unicode-ident` | =1.0.27 | 2026-10-12 | (MIT OR Apache-2.0) AND Unicode-3.0 | <https://crates.io/crates/unicode-ident/1.0.27> | derive identifier parsing |
| `zmij` | =1.0.23 | 2026-07-13 | MIT | <https://crates.io/crates/zmij/1.0.23> | JSON number formatting |

The memory crate uses serde for event types and serde_json for contract tests. All other workspace members retain their existing dependencies. Each memory archive matched its registry SHA-256 in Cargo.lock. The RustSec advisory database at `7720381ba9643c278c87f0a39c94c5e129d1522d` contained no entries for these eleven package names.

## Expected, not yet added

No version has been chosen for any of these and no age has been checked. Each is added, with its version, link and
release date, when it is first needed.

| Crate | Needed for | First row |
| --- | --- | ---: |
| `sha2` | SHA-256 in the wire handshake, the test seam and the workflow log's witness; replaces `dostoevsky-format::sha256` | now |
| `tokio` | the server's network I/O | 11 |
| `rustls` | TLS in the server and the gateway | 11 |
| `pyo3` | the Python binding | 14 |
| `napi`, `napi-derive` | the Node addon | 14 |
| `wasm-bindgen` | WebAssembly builds of the two crates without I/O | 14 |

## Own code where a crate would be usual

| Code | Where | Why |
| --- | --- | --- |
| JSON reader and writer | `dostoevsky-format::gojson` | The format is the output of Go's encoder, byte for byte, and what Go's decoder accepts |
| Reading times | `dostoevsky-format::gotime` | What Go's `Time.UnmarshalJSON` accepts is wider than RFC 3339 |
| base64 | `dostoevsky-format::base64` | Part of the same Go-compatible encoding |
| CRC-32C | `dostoevsky-format::crc32c` | Small, and uses the processor's instructions directly |
| SHA-256 | `dostoevsky-format::sha256` | **Temporary.** `sha2` replaces it as soon as a registry can be reached. Until then it is checked against the standard vectors and 200 digests from another implementation |
