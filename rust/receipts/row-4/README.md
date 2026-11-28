# Receipts for row 4: the journal, the log state, the sync primitives, the replayer

Every path is relative to the repository root.

| File | What it shows |
| --- | --- |
| `environment.txt` | machine, toolchains, the stand-in used for the `subtle` crate on a machine without a registry |
| `rust-check.txt` | `make rust-check` with the pinned Rust 1.97.0: format, lints as errors, 67 tests |
| `go-verify.txt` | `make verify`: every Go package passes |
| `conformance.txt` | `make conformance-rust`: 48 pairings pass, 128 fail. The 48 are the 44 pairings of Go with itself and 4 of cases without a `switch` step; every pairing that needs a Rust store fails, because the node is row 6 |
| `differential-go-rust.txt` | both drivers through every trace: the seam and binding traces are identical; the six store traces differ at `open`, for the same reason |

## What is checked against Go, and by what

| Module | Go's own results | Rust test |
| --- | --- | --- |
| `logstate`, `replay` | `logstate-go.txt`: 19,276 steps of 120 random walks over two states and their replayers | `the_log_state_and_the_replayer_match_go`; it also checks that a failing step leaves the state as it was |
| `entry` | `journal-entries-go.txt`: 5,579 payloads: 2,309 accepted and written again, 14 that Go writes in their zone and Rust refuses to write, 3,256 refused | `journal_entries_read_and_write_as_in_go` |
| `journal` | `journal-go.txt`: 150 frames, 402 recoveries, 560 `frameAt`, 580 `laterFrames`, 4 refusals to cut with frames far behind | `the_journal_matches_go`; it also checks that a refused journal is left as it was |
| `journal`, `sync` on disk | none: these are about the system | `tests/journal.rs`: the two locks, the incomplete-backup guard, the size cap, writes refused before recovery with every earlier frame intact, a failure injected at `journal.write`, `journal.sync` and `dirsync`, and a process killed at each journal point |

## Named points row 4 reaches

`journal.write`, `journal.sync` and `dirsync`. For each, a failure is injected and its effect checked. For the two
journal points a process is killed there: it writes `seam: killing at <point>, pass 1` and nothing else, dies by
SIGKILL, and the journal it leaves opens with the first entry, and with the second only when the kill came after the
write.

## Not done

- **Store traces and kill steps in the differential.** Nothing in the driver reaches row 4's code until the node is
  ported (row 6): `open` still answers "not ported".
- **Go 1.27.0.** The three new vector files come from Go 1.24.7; two of them are guarded for 1.27.0.
- **The zone of a record's time** is not carried (`PORT-NOTES.md`, note 43).
