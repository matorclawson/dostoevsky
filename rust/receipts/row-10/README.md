# Receipts for row 10

One run of `scripts/rust_receipts.sh rust/receipts/row-10`, at the commit and tree `environment.txt` names, from a
clean working tree. Every part passed; the script ended with status 1 because four things are NOT_RUN. Every file
ends with a line naming itself, and each was read again at the end and had the digest taken when it was written.

The Go on this machine is 1.24.7. The Go halves of the differential, of conformance and of the comparison of the
tools were built with it, not with the pinned go1.27.0.

| File | What it shows |
| --- | --- |
| `claimed` | one line, created with the directory under the shell's `set -C`: the file whose exclusive creation gave the directory to this run |
| `environment.txt` | the commit, its tree, a clean working tree; Linux x86-64, Go 1.24.7, Rust 1.97.0. NOT_RUN: the pinned Go, the committed `Cargo.lock`, the locked `subtle` (a stand-in for 2.6.1 from a local path), ARM64 |
| `status.txt` | the exit status of every part: twelve PASS |
| `build.txt`, `drivers.txt` | PASS. The two drivers and the four tools built by this run, Rust's with `--locked` and taken from the paths cargo reported; the SHA-256 and size of each |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 156 tests passed, 0 failed |
| `private-calls.txt` | PASS. Each of the 21 examples that must not compile is refused once, for the private item it names |
| `crc32c-backend.txt` | PASS. CRC-32C went through `sse4.2` |
| `differential-selftest.txt` | PASS. 80 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 42 comparisons, 0 different |
| `differential-go-rust.txt` | PASS. 42 comparisons, 0 different, 0 broken: every trace in every format agrees with Go, in replies and in files, and every reply is the same bytes. The three workflow traces are among them, with 22 kills |
| `conformance.txt` | PASS. 176 pairings pass, 0 fail: the 48 of the workflow cases among them, each engine opening what the other wrote |
| `tools-compare.txt` | PASS, with `--all-cases`. 275 command lines of `dost-repair` and `dost-storage`, 0 different, 0 skipped |
| `still-clean.txt` | PASS. At the end the commit, its tree and `Cargo.lock` were what they were at the start, the drivers and the tools had the hashes of `drivers.txt`, and no tracked file had changed nor a new one appeared |

## NOT_RUN

- The four lines of `environment.txt`.
- `rust/testdata/regenerate.sh`, which runs only under go1.27.0.
- macOS.
- The files as each kill left them: the traces compare the replies after the store is opened again and the files
  at the end.
- A signal sent to Go's `dost-storage` while it works, as a kept test: it was run by hand.
- A failure at the rename and the directory sync of the first `create_segment`: no named point stands there in
  either engine.

## Run beside these receipts, not by the script

- `scripts/rust_receipts.sh --claim-probe`: 3000 rounds of eight callers with the system's `mkdir` (GNU coreutils
  9.4) and 3000 with a `mkdir` that reports success for a directory that is there:
  `rounds=3000 more-than-one-winner=0 no-winner=0` both times. The claim as it was before, with that same stand-in:
  more than one winner in 300 rounds of 300.
- A second run given this directory: refused with status 3, nothing written.
- The fault injections, the store tests six times over and the signal test with its stand-ins were run at
  `ff6d299b` and not again: since then only `scripts/rust_receipts.sh` and the notes have changed.
