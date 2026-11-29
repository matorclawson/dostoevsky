# Receipts for row 7: retention of a legacy journal

One run of `scripts/rust_receipts.sh rust/receipts/row-7`, at the commit and tree `environment.txt` names, from a
clean working tree. The script ended with status 1, as it must here: two parts are FAIL and four things are NOT_RUN.

| File | What it shows |
| --- | --- |
| `environment.txt` | the commit, its tree, a clean working tree; Linux x86-64, Go 1.24.7, Rust 1.97.0. NOT_RUN: the pinned Go, the committed `Cargo.lock` and the locked `subtle` (a stand-in for 2.6.1 from a local path), ARM64 |
| `status.txt` | the exit status of every part: seven PASS, two FAIL |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 108 tests passed, 0 failed |
| `private-calls.txt` | PASS. The 21 examples that must not compile are each refused for calling something private, and for nothing else |
| `crc32c-backend.txt` | PASS. CRC-32C went through `sse4.2` |
| `differential-selftest.txt` | PASS. 65 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 35 comparisons, 0 different |
| `differential-go-rust.txt` | FAIL, status 1. 35 comparisons, 3 different, 0 broken. The 3 are requests of row 8: backup and migration in both formats, and `verify` at the end of `publish-read-commit` on a segmented store. `retention` and `retention-kills` on a legacy journal are the same byte for byte |
| `conformance.txt` | FAIL, status 1. 114 pairings pass, 62 fail. After row 6 it was 109 and 67; the 5 that stopped at `retain` on a legacy journal pass. Of the 62, 48 stop at `wf_open` (row 10) and 14 at `backup` or `inspect` (row 8) |
| `build.txt` | PASS. Both drivers built, the Rust one with `--locked` |

## What the kill steps cover

`retention-kills` fails a legacy retention at its write, its sync and its rename, and kills both engines at the
write, the sync, the rename, the directory sync and the release of the old file, opening the store again each
time. Both engines die at the same point on the same pass, answer the same afterwards in 87 replies, and leave
the same five files, three of them staging files of the retentions that were killed before the rename.

## NOT_RUN

- The four lines of `environment.txt`.
- Kill steps inside backup, migration and workflow commits: rows 8 to 10.
- Seeds split over several frames are not compared with Go byte for byte; a Rust test covers them.
