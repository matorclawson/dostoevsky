# Receipts for row 5: the segment layer

Every path is relative to the repository root.

| File | What it shows |
| --- | --- |
| `environment.txt` | machine, toolchains, the stand-in used for the `subtle` crate on a machine without a registry |
| `rust-check.txt` | `make rust-check` with the pinned Rust 1.97.0: format, lints as errors, 71 tests |
| `go-verify.txt` | `make verify`: every Go package passes |
| `conformance.txt` | `make conformance-rust`: 48 pairings pass, 128 fail, as after row 4: every pairing that needs a Rust store fails, because the node is row 6 |

## What is checked against Go, and by what

`rust/testdata/seglayer-go.txt` holds 5,334 rows of the Go engine's own results, and
`the_segment_layer_matches_go` reproduces every one:

| Rows | What |
| --- | --- |
| 28 names, 44 headers, 60 `lastFrameOf` | `parseSegName`, `checkSegHeader` with every bit of the header flipped, frames whole and cut |
| 220 scans | `scanSegmentCore` on a segment file whole and damaged, with five read sizes from 1 byte up: what it returned, each record it saw, the file's size afterwards, and the index it built, encoded |
| 70 lives of a log | 1,422 appends that succeed and 233 that fail at a point, 435 rolls, 293 reopenings, 326 reads, 301 lookups, 497 ID searches with their probe, load and rebuild counts, retirement with and without a reader, index and filter files removed or damaged, and 259 listings of the directory with each file's size and CRC-32C |
| 63 others | `rangeBytes`, `checkSegmentRange`, `partialMarker`, `abandonedFirstInit` on 24 directories |

The listings compare the bytes of every `.log`, `.idx` and `.bloom` file Rust wrote with what Go wrote.

## Named points row 5 reaches

`segment.write`, `segment.sync`, `workflow.mid_append` and `range.publish`. For the first three a failure is injected
in the lives above, in both engines, and `tests/seglayer.rs` kills a process there: it writes the kill line and
nothing else, dies by SIGKILL, and the log it leaves opens with three records after `segment.write`, six after
`segment.sync`, and four after `workflow.mid_append`, where half an append reached the file and opening cuts the torn
frame. `range.publish` is in the code and has no test yet: `write_segment_range` is first called by the node.

## NOT_RUN

Two failure paths of the segment layer are ported and no test runs them, because nothing can make them fail without
Go's file-system interface (`PORT-NOTES.md`, note 50), and no named point stands at either place in either engine:

| Path | Where | What it should do |
| --- | --- | --- |
| NOT_RUN: the rename of a new segment into place fails | `create_segment` | the temporary file is removed, the log stops with the error |
| NOT_RUN: the sync of the directory after that rename fails | `create_segment` | the log stops with `Uncertain`: whether the segment survives a crash is not known |

The same two steps in `write_hint` (an index or filter file) are NOT_RUN as well; there a failure is recorded and is
not an error. A named point at these places would need a new name in the Go engine's list of points as well as here,
so none was added.

## Not done

- **The node's part of `segmented_node.go`** (`PORT-NOTES.md`, note 54): it is methods of the node, row 6.
- **A failed rename or directory sync** cannot be injected without Go's file-system interface (note 50).
- **Go 1.27.0:** `seglayer-go.txt` comes from Go 1.24.7. It holds no JSON.
