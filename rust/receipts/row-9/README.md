# Receipts for row 9

One run of `scripts/rust_receipts.sh rust/receipts/row-9`, at the commit and tree `environment.txt` names, from a
clean working tree. The script ended with status 1: one part is FAIL and four things are NOT_RUN. Every file ends
with a line naming itself, and each was read again at the end and had the digest taken when it was written.

The Go on this machine is 1.24.7. The Go halves of the differential, of conformance and of the comparison of the
tools were built with it, not with the pinned go1.27.0.

| File | What it shows |
| --- | --- |
| `environment.txt` | the commit, its tree, a clean working tree; Linux x86-64, Go 1.24.7, Rust 1.97.0. NOT_RUN: the pinned Go, the committed `Cargo.lock`, the locked `subtle` (a stand-in for 2.6.1 from a local path), ARM64 |
| `status.txt` | the exit status of every part: eleven PASS, one FAIL |
| `build.txt`, `drivers.txt` | PASS. The two drivers and the four tools built by this run, Rust's with `--locked` and taken from the paths cargo reported; the SHA-256 and size of each |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 131 tests passed, 0 failed. The temporary directory was three directories below its mount |
| `private-calls.txt` | PASS. Each of the 21 examples that must not compile is refused once, for the private item it names |
| `crc32c-backend.txt` | PASS. CRC-32C went through `sse4.2` |
| `differential-selftest.txt` | PASS. 75 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 39 comparisons, 0 different |
| `differential-go-rust.txt` | PASS. 39 comparisons, 0 different, 0 broken: every trace in every format agrees with Go, in replies and in files, and every reply is the same bytes |
| `conformance.txt` | FAIL, status 1. 128 pairings pass, 48 fail, every one of them at `wf_open` (row 10) |
| `tools-compare.txt` | PASS. 275 command lines of `dost-repair` and `dost-storage`, 0 different, 0 skipped: exit status, standard output, standard error and every file left in each engine's directory |
| `still-clean.txt` | PASS. At the end the commit, its tree and `Cargo.lock` were what they were at the start, the drivers and the tools had the hashes of `drivers.txt`, and no tracked file had changed nor a new one appeared |

## NOT_RUN

- The four lines of `environment.txt`.
- `rust/testdata/regenerate.sh` under go1.27.0. `json-errors-go.txt` holds go1.27.0's rows as they were returned;
  `foreign-text-go.txt` holds rows derived from Go 1.24.7's; `workflowlog-go.txt` was written by Go 1.24.7.
- The workflow log's replay on macOS, and with the temporary directory on a mount of its own other than `/dev/shm`.
  Outside this run it passed with the temporary directory two, three, four and six directories below its mount.
- A process killed at the workflow log's points: the requests that reach them are row 10's. The same points are
  compared as failures returned in the process, in `workflowlog-go.txt`.
- A signal sent to `dost-storage` while it works, in the comparison of the tools.
- A failure at the rename and the directory sync of the first `create_segment`: no named point stands there in
  either engine.
