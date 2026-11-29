# Receipts for row 8

One run of `scripts/rust_receipts.sh rust/receipts/row-8`, at the commit and tree `environment.txt` names, from a
clean working tree. The script ended with status 1: one part is FAIL and four things are NOT_RUN. Every file ends
with a line naming itself.

| File | What it shows |
| --- | --- |
| `environment.txt` | the commit, its tree, a clean working tree; Linux x86-64, Go 1.24.7, Rust 1.97.0. NOT_RUN: the pinned Go, the committed `Cargo.lock`, the locked `subtle` (a stand-in for 2.6.1 from a local path), ARM64 |
| `status.txt` | the exit status of every part: ten PASS, one FAIL |
| `build.txt`, `drivers.txt` | PASS. Both drivers built by this run, the Rust one with `--locked` and taken from the path cargo reported; the SHA-256 and size of each |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 113 tests passed, 0 failed |
| `private-calls.txt` | PASS. Each of the 21 examples that must not compile is refused once, for the private item it names |
| `crc32c-backend.txt` | PASS. CRC-32C went through `sse4.2` |
| `differential-selftest.txt` | PASS. 69 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 37 comparisons, 0 different |
| `differential-go-rust.txt` | PASS. 37 comparisons, 0 different, 0 broken: every trace in every format agrees with Go, in replies and in files |
| `conformance.txt` | FAIL, status 1. 128 pairings pass, 48 fail, every one of them at `wf_open` (row 10) |
| `still-clean.txt` | PASS. At the end the commit, its tree and `Cargo.lock` were what they were at the start, both drivers had the hashes of `drivers.txt`, and no tracked file had changed nor a new one appeared |

## NOT_RUN

- The four lines of `environment.txt`.
- `rust/testdata/regenerate.sh` under Go 1.27.0 for `repair-go.txt`, which is new.
- Kill steps inside workflow commits: rows 9 and 10.
- A failure at the rename and the directory sync of the first `create_segment`: no named point stands there in
  either engine.
