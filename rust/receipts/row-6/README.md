# Receipts for row 6: the node

Made from the commit before the one that adds this directory, on the machine `environment.txt` describes: Linux
x86-64, Go 1.24.7, Rust 1.97.0, a stand-in for `subtle`. Its three NOT_RUN lines stand for every file here.

| File | What it shows |
| --- | --- |
| `rust-check.txt` | `make rust-check`: `cargo fmt --check`, `cargo clippy -D warnings`, and 91 tests passed, 0 failed. Eight of them are the crate documentation's examples: one that compiles and seven calls into the segment layer that must not |
| `conformance.txt` | `make conformance-rust`: 109 pairings pass, 67 fail. After row 5 it was 48 and 128. Each of the 67 stops at a request of a later row: 48 at `wf_open` (row 10), 14 at `backup` or `inspect` (row 8), 5 at `retain` on a legacy journal (row 7) |
| `differential-go-rust.txt` | every trace, Go against Rust: 34 comparisons, 4 different. The 4 are the requests of later rows: legacy retention (row 7), backup and migration in both formats, and `verify` at the end of `publish-read-commit` on a segmented store (row 8). Every other reply and every other file is the same byte for byte, `store-kills` and `node-edges` in both formats among them |
| `differential-go-go.txt` | the Go driver against itself, six runs: 34 comparisons, 0 different each time |
| `differential-selftest.txt` | the runner against its stand-in drivers: 61 cases, 0 failed. Seven are for a request at which every engine must die |
| `crc32c-backend.txt` | CRC-32C went through `sse4.2` |
| `go-verify.txt` | `make verify`: every Go package passes |

## What the kill steps cover

`store-kills` kills each engine seven times in the segmented format and four times in the legacy one, opens the
store again each time, and goes on: a first segmented initialisation at `range.publish`; a publish at
`journal.sync` or `segment.sync` and at `journal.write` or `segment.write`; a commit at the write; a batch at the
sync; segmented retention at `range.publish` and at `dirsync`. Both engines die at the same point on the same pass,
answer the same afterwards, and leave the same 10 files.

## NOT_RUN

- The pinned Go, the locked `subtle`, ARM64: as `environment.txt` says. `scripts/rust_receipts.sh <directory>`
  writes five of these files on a machine that has them.
- A kill inside legacy retention, backup, migration or a workflow commit: those requests are rows 7 to 10.
- The rename of a new segment into place and the directory sync after it, in `create_segment`: no named point
  stands there in either engine.
