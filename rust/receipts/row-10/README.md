# Receipts for row 10

One run of `scripts/rust_receipts.sh rust/receipts/row-10`, at the commit and tree `environment.txt` names, from a
clean working tree. Every part passed; the script ended with status 1 because four things are NOT_RUN. Every file
ends with a line naming itself, and each was read again at the end and had the digest taken when it was written.

The Go on this machine is 1.24.7. The Go halves of the differential, of conformance and of the comparison of the
tools were built with it, not with the pinned go1.27.0.

| File | What it shows |
| --- | --- |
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

- `cargo test -p dostoevsky-workflow` six times in a row: 14 passed each time. The test of the owner's panic starts
  twenty processes in each.
- `tests/signal_cleanup.rs` against Rust's tool four times and against Go 1.24.7's three times: passed each time,
  and in every one the tool was held at the first try.
- The same test with stand-ins for the tool, and with its longest wait cut to five seconds for those runs: one that
  ends at once with 3, one that ends at once with 0, one that never stages, and one that stages and ignores the
  signal. Each fails the test with its own message, within the limit, and none is left running. With the first
  while set to three seconds the tool goes past the half four times and is held at the fifth try.
- Failures of system calls, injected with `strace` while each engine opens a workflow store, new and in each of the
  22 states a kill leaves: every sync and rename, and the open and the write of `RANGE.tmp`, failed with `EIO`,
  one path and one call at a time. 106 failures: the trees left are the same in all, the replies the same bytes
  in 83, and in the other 23 they differ only in the name of the scratch directory each engine ran in, which the
  error of that directory's own sync names.
- The close of `RANGE.tmp` failed the same way, on each state that writes `RANGE`: both engines refuse to open with
  `close store/segments/RANGE.tmp: input/output error` and leave `RANGE.tmp`.
- `scripts/rust_receipts.sh --self-test` 300 times in a row: no part failed.
