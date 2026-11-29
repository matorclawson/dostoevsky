# Receipts for rows 6 and 7 on `main` `f6816266`

One run of `scripts/rust_receipts.sh rust/receipts/row-7`, at the commit and tree `environment.txt` names, from a
clean working tree. The script ended with status 1, as it must here: two parts are FAIL and four things are NOT_RUN.
Every file ends with a line naming itself.

| File | What it shows |
| --- | --- |
| `environment.txt` | the commit, its tree, a clean working tree; Linux x86-64, Go 1.24.7, Rust 1.97.0. NOT_RUN: the pinned Go, the committed `Cargo.lock`, the locked `subtle` (a stand-in for 2.6.1 from a local path), ARM64 |
| `status.txt` | the exit status of every part: nine PASS, two FAIL |
| `build.txt`, `drivers.txt` | PASS. Both drivers built, the Rust one with `--locked`; the SHA-256 and size of each |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 110 tests passed, 0 failed |
| `private-calls.txt` | PASS. Each of the 21 examples that must not compile is refused once, for the private item it names |
| `crc32c-backend.txt` | PASS. CRC-32C went through `sse4.2` |
| `differential-selftest.txt` | PASS. 65 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 35 comparisons, 0 different |
| `differential-go-rust.txt` | FAIL, status 1. 35 comparisons, 3 different, 0 broken. The 3 are requests of row 8: backup and migration in both formats, and `verify` at the end of `publish-read-commit` on a segmented store |
| `conformance.txt` | FAIL, status 1. 114 pairings pass, 62 fail: 48 stop at `wf_open` (row 10) and 14 at `backup` or `inspect` (row 8) |
| `still-clean.txt` | PASS. After every other part no tracked file had changed and no new file had appeared outside this directory |

## NOT_RUN

- The four lines of `environment.txt`.
- `rust/testdata/regenerate.sh` under Go 1.27.0.
- Kill steps inside backup, migration and workflow commits: rows 8 to 10.
- A failure at the rename and the directory sync of the first `create_segment`: no named point stands there in
  either engine.
