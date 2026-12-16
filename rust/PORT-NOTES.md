# Port notes

Phase 1 of the Rust engine is a faithful port of the Go engine: the same on-disk bytes, the same wire bytes, the same
error codes, the same results on the conformance suite. This file records how the Rust code maps to the Go code, each
Go behavior the port keeps on purpose, each it changes, and what is not yet known.

## State

| Row | What | State |
| ---: | --- | --- |
| 0 | Workspace, layout, JSON as Go writes and reads it, the test seam, the conformance driver, the differential driver | Done |
| 1 | Wire codec | Done |
| 2 | Segment frames, checkpoints, the record scanner | Done |
| 3 | Index sidecars and ID structures | Done, except what acts on the segment layer or the stream (note 24) |
| 4 | The journal, the log state, the sync primitives, the replayer | Done |
| 5 | The segmented store's files: segments, their scan, the segment log, the index and filter hints, the `RANGE` file | Done |
| 6 | The node: opening, publishing, reading, committing, the publish queue, the size cap, and the node's half of a segmented store with its retention | Done |
| 7 | Retention of a legacy journal | Done |
| 8 | Backup, verification, migration, inspection, repair, upgrade, and the two command-line tools `dost-repair` and `dost-storage` | Done |
| 9 | The workflow log | Done |
| 10 | The workflow store | Done |
| 11 | The wire server and the server command, without TLS | Done (notes 112 to 118) |
| 12 | The mesh of peers, the HTTP API for clients, and the gateway command, without TLS | Done (notes 119 to 125) |
| 13 | The sketches | Done (notes 126 to 128) |
| 11a | The wire server on one loop: no thread for a connection or for a read that waits | Done (notes 112, 113 and 115) |
| 14a | The Python binding | Done (notes 137 to 142) |
| 14b | The Node addon and the WebAssembly module | Done (see "The Node addon") |
| 15 | TLS in the server, on its loop, the gateway and their commands | Done (notes 129 to 134) |

Every request of the driver works, the `wf_` requests among them. All 176 conformance pairings pass
(`rust/receipts/row-tls/conformance.txt`). The differential agrees with Go at every comparison, 42 of them, and every
reply in it is the same bytes in both engines. The two tools agree with Go's on each of 275 command lines
(`rust/receipts/row-tls/tools-compare.txt`). The two servers give the same answers in each of the 44 cases of
`scripts/server_compare.py` (`rust/receipts/row-tls/server-compare.txt`), and the two gateways in each of
the 79 cases of `scripts/gateway_compare.py` (`rust/receipts/row-tls/gateway-compare.txt`).

## Map from Go to Rust

One Rust module per Go file, with the same name, so the two can be read side by side. A module that is still a stub
says so in its first line and names its row.

| Row | Go | Crate | Module | State |
| ---: | --- | --- | --- | --- |
| 0, 6, 8, 10 | `cmd/dost-conform/main.go`, `workflow.go` | `dostoevsky-cli` | `conform`, binary `dost-conform` | ported |
| 0 | `internal/seam/seam.go` | `dostoevsky-core` | `seam` | ported |
| 0 | `internal/seam/points.go` | `dostoevsky-core` | `seam` (`POINTS`, `arm`, `disarm`, `due`, `fire`, `at`) | ported; the points of rows 9 and 10 are not reached yet |
| 0 | the sentinel errors in `node.go` and its neighbours | `dostoevsky-core` | `errors` | ported |
| 0 | `encoding/json` as the engine uses it | `dostoevsky-format` | `gojson`, `base64` | ported for strings, integers and bytes |
| 0 | `strconv.Quote`, as `%q` in error texts | `dostoevsky-format` | `goquote` | ported, for text and for bytes that are not UTF-8 |
| 0, 4 | `encoding/json` binding a value to a struct | `dostoevsky-format` | `gobind` | ported for the driver's request and the journal's entry |
| 1 | `wire/wire.go` | `dostoevsky-wire` | `wire` | ported |
| 2 | `frame3.go` | `dostoevsky-format` | `frame3` | ported |
| 2 | `checkpoint3.go` (format half) | `dostoevsky-format` | `checkpoint3` | ported |
| 2 | `recordscan.go` | `dostoevsky-format` | `recordscan` | ported |
| 2 | `crcTable` in `journal.go` | `dostoevsky-format` | `crc32c` | ported |
| 2 | `Time.UnmarshalJSON` | `dostoevsky-format` | `gotime` | ported (reading) |
| 3 | `admission.go` (the sketch) | `dostoevsky-core` | `admission` | ported |
| 5 | `admission.go` (admission and eviction) | `dostoevsky-core` | `seglayer` | ported |
| 3 | `id_index.go` (the index) | `dostoevsky-core` | `id_index` | ported |
| 6 | `id_index.go` (`storedID`) | `dostoevsky-core` | `node` (`Stream::stored_id`) | ported |
| 3 | `idfilter.go` (the filter) | `dostoevsky-format` | `idfilter` | ported |
| 5 | `idfilter.go` (the cache, the `.bloom` file, `PrepareIDFilters`) | `dostoevsky-core` | `seglayer` | ported |
| 3 | `location_index.go` | `dostoevsky-core` | `location_index` | ported |
| 3 | `segindex.go` | `dostoevsky-format` | `segindex` | ported |
| 4 | `journal.go`; `frameAt` and `laterFrames` of `repair.go` | `dostoevsky-core` | `journal` | ported |
| 4 | `entry` and the types it points to (`journal.go`, `node.go`, `retention.go`) | `dostoevsky-core` | `entry` | ported |
| 4 | `logstate.go`; `startNextOf` of `segindex.go` | `dostoevsky-core` | `logstate` | ported |
| 4 | `sync_linux.go`, `sync_other.go`; `syncDir` of `backup.go` | `dostoevsky-core` | `sync` | ported |
| 4, 5 | `os.MkdirAll`, `os.ReadDir` and `os.RemoveAll` as the engine uses them | `dostoevsky-core` | `goos` | ported (note 111) |
| 5 | `seglayer.go` | `dostoevsky-core` | `seglayer` | ported |
| 5 | `segmented_node.go` (the `RANGE` file, the abandoned first initialisation) | `dostoevsky-core` | `segmented_node` | ported |
| 6 | `segmented_node.go` (the methods of the node) | `dostoevsky-core` | `segmented_node` | ported |
| 6 | `batch.go` | `dostoevsky-core` | `batch` | ported |
| 6 | `cap.go` | `dostoevsky-core` | `cap` | ported |
| 6 | `node.go` | `dostoevsky-core` | `node` | ported |
| 6 | `notify.go` | `dostoevsky-core` | `notify` | ported |
| 6 | `publish_batch.go` | `dostoevsky-core` | `publish_batch` | ported |
| 6 | `publish_queue.go` | `dostoevsky-core` | `publish_queue` | ported |
| 6 | `stream.go` | `dostoevsky-core` | `stream` | ported |
| 7 | `retention.go` | `dostoevsky-core` | `retention` | ported |
| 8 | `backup.go` | `dostoevsky-core` | `backup` | ported |
| 8 | `migration.go` | `dostoevsky-core` | `migration` | ported |
| 8 | `repair.go` | `dostoevsky-core` | `repair` | ported |
| 8 | `upgrade.go` | `dostoevsky-core` | `upgrade` | ported |
| 9 | `workflow_log.go` | `dostoevsky-core` | `workflow_log` | ported |
| 10 | `workflow/store.go` | `dostoevsky-workflow` | `store` | ported |
| 11 | `wireserver/conn.go` | `dostoevsky-server` | `conn` | ported |
| 11 | `wireserver/pool.go` | `dostoevsky-server` | `pool` | ported |
| 11 | `wireserver/sequencer.go` | `dostoevsky-server` | `sequencer` | ported |
| 11 | `wireserver/server.go` | `dostoevsky-server` | `server` | ported |
| 12 | `clienthttp/handler.go` | `dostoevsky-server` | `clienthttp` | ported |
| 12 | `peers.go` | `dostoevsky-core` | `peers` | ported |
| 13 | `sketch/hll.go` | `dostoevsky-core` | `sketch::hll` | ported |
| 13 | `sketch/hot_topics.go` | `dostoevsky-core` | `sketch::hot_topics` | ported |
| 13 | `sketch/latency.go` | `dostoevsky-core` | `sketch::latency` | ported |
| 4 | `checkpoint3.go` (the replayer) | `dostoevsky-core` | `replay` | ported |
| 8 | `cmd/dost-repair`, `cmd/dost-storage` | `dostoevsky-cli` | binaries of the same names (`repair_tool`, `storage_tool`, `goflag`) | ported |
| 11 | Go's `net.Listener`, `net.Conn`, `context` and closed channels as the server uses them | `dostoevsky-server` | `sock`, `done` | ported (notes 113, 114) |
| 11 | `cmd/dostoevsky-server` | `dostoevsky-cli` | binary of the same name (`server_tool`) | ported (notes 116, 117); TLS in row 15 (notes 129 to 134) |
| 12 | Go's `net/http` as the handlers, the mesh and the gateway use it | `dostoevsky-core`, `dostoevsky-server` | `gohttp`, `http` | ported (notes 119, 120) |
| 12 | `cmd/dostoevsky-gateway` | `dostoevsky-cli` | binary of the same name (`gateway_tool`) | ported (note 124); TLS in row 15 (notes 129 to 134) |
| 14a | (none: no Go binding; the reference is `cmd/dost-conform`) | `dostoevsky-py` | the Python module `dostoevsky_engine` | written (notes 137 to 142) |
| 14b | (none: the Go engine through `cmd/dost-conform`) | `dostoevsky-node` | `addon`, `napi`, `stores`; `index.js` | written (see "The Node addon") |

`peers` and the `sketch` package are in `dostoevsky-core`. `clienthttp` is in `dostoevsky-server`, and the gateway
binary in `dostoevsky-cli`, beside the server's. Not ported in phase 1: `cmd/plots`, `cmd/sketchreport`, `examples/`, `benchmarks/`, the existing
clients. `benchmarks/rustcore` is a frozen record of an earlier prototype: it lies outside `rust/`, is not a workspace
member, and the gates do not touch it.

Where a Go file mixes encoding with file access, the encoding goes to `dostoevsky-format` and the file access to
`dostoevsky-core`. The placement of the row 4 files in the table is provisional until they are ported.

## What Go does, and what Rust does

### The JSON encoding

1. **The format is the output of Go 1.27.0's `encoding/json`.** Go writes `<`, `>` and `&` as `\u003c`, `\u003e`,
   `\u0026`; U+2028 and U+2029 as escapes; control bytes as `\b`, `\f`, `\n`, `\r`, `\t` or `\u00XX`; struct fields in
   declaration order and map keys sorted by bytes. Rust (`gojson`) writes the same bytes. Checked against 2,075 strings
   written by Go 1.27.0.
2. **Invalid UTF-8.** Go 1.27.0 writes each invalid byte as the three bytes EF BF BD; earlier releases wrote the six
   characters `\ufffd`. Rust writes the 1.27.0 form and reads both. Go replaces one invalid byte at a time; Rust's own
   lossy conversion replaces a whole invalid sequence at once, so `gojson` does not use it.
3. **What Go's decoder accepts.** Invalid UTF-8 inside strings, unpaired surrogate escapes (replaced by U+FFFD, and what
   follows read again on its own), duplicate keys (the last wins), and nesting up to 10,000. Rust accepts the same and
   refuses the same. Checked against 1,595 inputs through Go 1.27.0's decoder.
4. **Nesting to 10,000 must not overflow the stack.** Go's stacks grow; a Rust thread's does not. The reader, the
   writer and the destructor of `gojson::Value` keep their own stacks.
5. **A nil byte slice and an empty one differ on the wire.** Go writes a nil `[]byte` as `null` and an empty one as
   `""`. Rust carries such fields as `Option<Vec<u8>>`, and each ported function returns the same one of the two as Go.
   Checkpoints turn an empty group state into nil (`cloneState`); `CpGroup3::state` is `None` for empty.
6. **Times.** Go's `Time.UnmarshalJSON` accepts more than RFC 3339: an hour of one digit, a comma before the fraction
   of a second, a zone offset of up to 24 hours and 60 minutes. The stricter checks in the Go source are switched off.
   Rust (`gotime`) accepts exactly the same inputs. Checked against 5,318 inputs. Writing times, and floating-point
   numbers, are added in the row that first needs them.

### The driver

7. **Requests are bound as Go's decoder binds the request struct,** and that is more than "the last value wins".
   - A key matches a field by exact name, else by its folded name: ASCII letters without regard to case, and also
     U+017F (long s) for `s` and U+212A (the kelvin sign) for `k`, which share a case-folding orbit with them.
   - `null` leaves a field as it is; for a slice or a map it makes the field nil. `null` for the whole request gives
     the zero request, which is then run and answered like any other.
   - A `[]byte` field takes base64 text or an array of numbers from 0 to 255.
   - A key given twice is bound twice, onto what the first left. Go decodes an array into the slice the field already
     holds, element over element, without clearing them, and cuts the slice to the new length without dropping what
     lay beyond. So in `{"nodes":["a","b","c"],"nodes":["z"],"nodes":[null,null]}` the field ends as `["z","b"]`. A
     map keeps its earlier entries; each new value starts from zero. `conform::Slice` carries the elements beyond the
     length for this.
   - Base64 text given to a `[]byte` field that already has bytes is written over the start of them, and the field is
     cut to the decoded length. What lay beyond stays and comes back with a later `null` element:
     `{"value":"aGk=","value":"","value":[null]}` binds `value` to the one byte `h`. This is Go 1.27.0. Go 1.24.7 made
     a new array there and the answer was a zero byte; 23 of the 7,621 rows differ between the two releases, all of
     this kind.
     Text longer than the bytes the field holds at that moment is written the same way: over the array, when the
     array once held that many bytes, so that older bytes beyond the text remain; into zeros otherwise. The last four
     rows hold Go 1.27.0's answers for this.
   - An unknown field, a value of the wrong type, a number outside the field's type, or an integer written with a
     fraction or exponent ends the driver with status 1 and no reply.
   - A request needs no newline: it is answered when its value is complete, and one may span lines.

   `rust/testdata/driver-requests-go.txt` holds the Go driver's own binding of 7,625 inputs, written by Go 1.27.0
   (`driver_vectors_test.go.txt`), and the Rust driver reproduces every row.
8. **A Go error can wrap several sentinels,** and the Go driver reports the first match in a fixed order. Rust's
   `errors::Error` carries every kind it wraps and `Error::code` applies that order. The three workflow codes
   (`start_conflict`, `stale`, `missing`) join with the workflow layer.
9. **`fix_inputs` must come before anything is opened.** Go's `seam.Fix` is not safe while a node or store is in use.
   The Rust driver refuses `fix_inputs` once a node or store is open.

### The seam

10. **Clock and random source follow Go's `internal/seam`.** The k-th reading after `fix` (k from 0) is
    `start + k * step`; `advance` moves the clock without counting as a reading; random bytes are
    SHA-256(seed || counter) blocks with seed and counter as 8 bytes little-endian, and what is left of a request's last
    block is not used again. Checked against 20 readings and 32 requests made of the Go package.
11. **Write order.** Where Go writes partitions and consumer groups it holds in maps (legacy retention, the legacy
    export of a segmented store, migration), it writes partitions ordered by topic and then number, and groups by name.
    Checkpoints order partitions by their stored identifier. Rust must write in these orders; a Go map written in map
    order anywhere else is a defect to report, not a behavior to copy. Nothing ported so far writes from a map.
12. **Named points.** Go's `internal/seam/points.go` lists 18 points. `Arm` refuses a name that is not in the list. An
    armed point fires exactly once, the first time it is reached after `skip` earlier times; `skip` is signed, and with
    a negative value the point never fires. `Disarm` reports whether the point fired. A point that does work before it
    fires calls `Due`, then `Fire`; every other point calls `At`. Rust's `seam` carries the same list and the same
    functions (`due`, `fire`, `at`), and the driver's `arm` and `disarm` reply as Go's do. Each ported module must
    reach each point at the boundary its Go counterpart does; nothing ported so far contains one.

    Two more rules of the point contract:
    - **A kill point writes one line to standard error before the process dies:** `seam: killing at <point>, pass <n>`,
      with n = skip + 1, then SIGKILL. `seam::kill_line` builds it, and a test starts a process that dies this way
      and checks the line and the signal.
    - **A point stays armed until `disarm`,** whether it has fired or not, and `arm` is refused meanwhile. The order
      and the texts are Go's. A name that is not a point is refused first: `seam: no point is named "<name>"`. Then
      the armed point refuses: `seam: point "<armed>" is armed and disarm has not reported it`, which names the point
      that is armed, not the one asked for. Both are the error `other`; only the code is compared between engines.
13. **The system's random source.** Unset, Go reads `crypto/rand`; Rust reads `/dev/urandom`. Platforms without that
    file need another source before the workflow layer can run there.

### The wire codec

14. **Names, keys and message IDs are bytes.** They are Go strings, checked for UTF-8 only where the protocol says so.
    Rust uses byte slices for the same reason. A decoder returns what it decoded together with its verdict, as the Go
    functions do: a refused request still carries the ID its ERROR must answer.
15. **`io.ReadFull` tells an input that ended before a part of the HELLO from one that ended inside it.** Rust's
    `read_exact` does not, so `read_hello` reads in its own loop and reports `Eof` or `UnexpectedEof` as Go would.

### Frames and checkpoints

16. **`checkpoint3.go` is split.** Its encoding (frames, the builder, `readCheckpoint3`) is in `dostoevsky-format`. Its
    replayer applies frames to the log state, so it is ported with `logstate`, in `dostoevsky-core`, in row 4.
17. **Record times.** Go carries a `time.Time` and converts at the frame, refusing an instant outside what an i64 of
    nanoseconds holds. Rust carries the nanoseconds, so such a time cannot be formed and there is nothing to refuse.
    `i64::MIN` stands for Go's zero time, as in the frame.
18. **The scanner's integer reader wraps on overflow.** Go's `canonicalUint` multiplies before it checks the digit
    count, and Go integers wrap. Rust uses wrapping arithmetic there; ordinary arithmetic panicked on a 19-digit number.
19. **Error texts.** Only error codes are compared between engines. The frame and checkpoint errors nevertheless carry
    Go's texts word for word, and the vectors check them.

### The build

20. **The source release copies `rust/` as it stands** (`scripts/release.sh`; a test requires every top-level directory
    to be listed). Cargo's build output therefore goes to `.dev/rust-target`, outside `rust/`.
21. **Fuzz targets.** `wire_test.go` and `frame3_test.go` have Go fuzz targets. Rust has none yet. In their place the
    tests replay the Go functions' own results on inputs damaged in many small ways (7,998 wire frames; 4,018 frame
    rows; 535 checkpoint streams; 801 segment index rows), and its results on large inputs and at the limits
    (`wire-more-go.txt`, `driver-requests-go.txt`, `frametime-go.txt`).

## Observed in the Go engine

22. **Without the seam, two runs of the Go engine differ in more than record times.** The differential driver, run
    with the Go engine against itself, shows differences in the legacy journal and the segment logs, and also in the
    `.idx` and `.bloom` sidecars and in a backup's `journal.v1`. **With the seam fixed they all vanish:** with a Go
    driver that serves `fix_inputs`, the Go engine against itself is identical in every trace, replies and files, in
    six runs out of six (`receipts/seam/`).
23. **A case without a `switch` step never runs its second engine.** The runner counts a case once per ordered pair of
    engines, and uses the second only after a `switch`. `incomplete-backup-directory` has none, so its pairing "Go then
    Rust" is the Go engine alone and passes whatever the Rust driver does. Two of the 28 passes of a run with both
    drivers are of this kind (`receipts/seam/conformance-pairings.txt`).

47. **`checkpointFollows` and a partition the checkpoint lacks.** Go at `c194afd` dereferenced a nil part there and
    stopped the process, when this state's partition ID is missing from the checkpoint's state and its name is the
    zero partition. Since `main` `f6816266` Go returns an error, `partition id N (name) is not in the checkpoint`,
    which is the text Rust returned from the start. `logstate-go.txt` has five steps that reach it.
## Index structures

24. **Three of the five files are split.** `segindex.go` and `location_index.go` are ported whole, apart from
    `startNextOf`, which reads the log state and comes with it. Of `idfilter.go` the filter is ported; its cache, the
    `.bloom` side file and `PrepareIDFilters` are methods of the segment layer and come with it. Of `id_index.go` the
    index is ported; `storedID` reads the journal and comes with the stream. Of `admission.go` the sketch is ported;
    admission and eviction act on the segment layer's cache and come with it.
25. **The ID table visits entries in Go's order.** A lookup stops at the first entry the caller confirms, so the order
    in which equal hashes are visited is behavior. Rust uses Go's slot function, growth rule and probe order; `each`
    and `lookup` are checked to visit in the same order as Go's.
26. **Partitions are held in maps and written sorted.** Go's index holds partitions in maps and sorts the keys when it
    writes the idx file. Rust holds them in ordered maps. The bytes are the same.
27. **The producer-ID fingerprint is seeded per process in both engines.** Go uses `maphash.MakeSeed`; Rust seeds its
    hasher once per process. The fingerprint is never stored, so the two need not agree.
28. **The location index stores a negative gap as a large unsigned number,** and adding it back wraps to the right
    address. Rust uses wrapping arithmetic there, as Go's integers do.

29. **The time field of a frame.** Go carries a `time.Time` and converts at the frame (`timeToNanos`,
    `nanosToTime`): the zero time is the reserved value, the smallest i64; an instant outside what an i64 of
    nanoseconds holds is refused. Rust carries the nanoseconds and converts where a time arrives as text, with
    `frame3::time_to_nanos` and `nanos_to_time`. `frametime-go.txt` holds Go's answers at both ends of the range, one
    nanosecond inside and outside, and for 900 other instants.
30. **`seal_frame3` checks its slice.** Go's `sealFrame3` is unexported and panics when fewer than 14 bytes follow
    `start`. The Rust function is public: it writes nothing and returns false.
31. **The handshake compares digests with the `subtle` crate.** Go uses `subtle.ConstantTimeCompare`; Rust uses
    `ConstantTimeEq` from `subtle` 2.6.1, the workspace's one outside crate (`DEPS.md`).
32. **Encoders leave the destination alone when they refuse.** Go's `AppendRequest`, `AppendReply` and `AppendHello`
    return `dst` unchanged with the error. The Rust ones append nothing. `wire-more-go.txt` holds Go's verdict and
    bytes for 5,577 calls of the three, and for 2,968 large inputs to the decoders, up to a body one byte beyond the
    maximum.

33. **Names in error texts are quoted as Go's `%q` quotes them.** Go writes a control character as `\x01` and a line
    end as `\n`; Rust's `{:?}` writes `\u{1}`. `dostoevsky-format::goquote::quote` is `strconv.Quote` for valid UTF-8.
    Which characters beyond ASCII are printed as they are comes from a table Go writes (`goquote_table.rs`, by
    `rust/testdata/quote_table.go`): the standard library's own notion differs, it escapes combining marks. The table
    follows the Unicode tables of the Go release that wrote it.
34. **CRC-32C says which implementation it uses.** `crc32c::backend` returns `sse4.2`, `armv8-crc` or `table`, by the
    same checks as `update`. The test that replays Go's CRC rows prints it.
35. **A decoded segment index carries its footer.** Go's `decodeSegIndex` returns the footer beside the index, and the
    loader assigns it to the index after one more check. Rust's `decode_seg_index` sets it on the index it returns,
    so no decoded index holds an empty footer.
36. **The ID table loses the largest offset, in both engines.** It stores an offset plus one and reads zero as an
    empty slot, so an offset of 2^64 - 1 wraps to zero: the entry is counted and never found. Go's integers wrap;
    Rust uses wrapping addition there, and 19 rows of `idtable-go.txt` hold Go's answers for such tables. A record
    offset cannot reach that value in a real store (offsets fit an int64).

## The journal, the log state and the replayer

37. **The log state reports the first fault in ascending order,** in both engines: the first partition ID, then the
    first group by name. Go kept partitions, groups and floors in maps and reported whichever its map order reached;
    since `main` `f6816266` it walks them in order (`order.go`), as Rust's ordered maps always did. The Go rows for
    these steps still hold only what did not depend on the order; the writer can say more when the rows are next
    written.
38. **A step that fails leaves the log state as it was,** in both engines. The Rust test checks it after every
    failing step of the 19,276.
39. **`ensure` with an error.** Go returns an ID and "created" beside the error (`pid, true, err`) when the ID it
    picked cannot be defined; they mean nothing. Rust returns the error alone.
40. **Texts with a topic that is not UTF-8.** Go's texts hold a topic's bytes as they are. Rust's texts are strings,
    so such a topic shows U+FFFD there. A group name is quoted with `%q` in both and reads the same.
41. **The replayer returns what it applied** (`Applied::Record`, `Applied::Commit`, `Applied::Checkpoint`) where Go
    calls `OnRecord` and `OnCommit`. The order is the same: the state is advanced first.
42. **A journal entry is written and read as Go's JSON writes and reads it** (`entry.rs`, note 7 for the reading).
    Unknown keys are ignored, as `json.Unmarshal` ignores them. A time is a string like any other: its escapes are
    decoded, and the result is read as RFC 3339. That is Go 1.27.0. Go 1.24.7 read the text between the quotes as it
    stood and so refused a time written with an escape, such as `"2026-11-28T10:00:00\u005a"`; that is the one row of
    `journal-entries-go.txt` on which the two releases differ.
43. **The zone of a record's time is carried only where it must be.** A time is moved to UTC when it is read, as
    long as its year in UTC is within 0 to 9999. Both engines stamp records in UTC, so their own journals hold `Z`
    only. A time whose year in UTC falls outside those years cannot be written in UTC:
    `0000-01-01T00:00:00+00:01` is in year -1, `9999-12-31T23:59:59-00:01` in year 10000. Such a time keeps the zone
    it was written with, in Go and in Rust, and is written back with it: `Record::zone` holds the offset, and is
    zero for every other time. 14 rows of `journal-entries-go.txt` are of this kind ("ok zoned"), at both edges, a
    nanosecond and a minute to either side; Rust writes each back byte for byte, and `retention-go.txt` has whole
    journals that hold such times, before and after a retention (note 83). The rule is Go's `decodeEntry`, which
    the writer of the rows calls.
44. **Journal errors.** `JournalError` has a variant for each thing Go's callers tell apart (`ErrIncompleteBackup`,
    `ErrJournalFull` and `ErrLimit`, the lock, an injected failure) and Go's text for what recovery finds. Two kinds
    of text differ: an error of the system has Rust's wording (`No such file or directory (os error 2)` where Go
    says `open x: no such file or directory`), and a payload that verifies but does not bind has Rust's reason where
    Go has its JSON decoder's words. Recovery puts `frame at N: ` before that reason and `read` does not, as in Go.
45. **Go's replaceable functions are not ported.** `syncParent`, `syncFile`, `syncData`, `oneIdentity` and
    `replayChunk` are variables that Go's tests replace. Rust has the named points for the first three
    (`dirsync`, `journal.write`, `journal.sync`), a field for the last (`Journal::replay_chunk`), and no stand-in for
    a set-user-ID process.
46. **`close`.** Go joins the errors of closing the two descriptors. Rust closes them when the journal is dropped
    and reports nothing; there is nothing to do about such an error at that point.
48. **A journal that holds frames refuses writes until it is recovered.** `open_journal` leaves `end` at 0, as Go's
    `openJournal` does, and `recover` moves it to the end of the last frame that verifies. Go's journal is internal
    and its one caller recovers before it writes. Rust's is a public type, so it guards itself: its state is private
    (`end()`, `fenced()`, `torn()`, `path()`), and `append`, `append_within` and `write_frames` on a journal that
    held bytes when it was opened return `NotRecovered` until a `recover` has succeeded. An empty journal can be
    written at once. A `recover` that fails leaves it refusing.
49. **A journal that ends before its measured size.** `recover` measures the file and then reads it. A read that
    finds no bytes where the size said there were some is an error in both engines (`EOF`, with `frame at N: `
    before it when a frame's body is what is missing), and the file is left alone. A read that returns some bytes
    and fewer than asked for is a torn tail, which is cut.

## The segment layer

50. **No file-system interface.** Go reaches the file system through `fsys` and `fsFile`, which its tests replace to
    make a write, a sync or a rename fail. Rust calls the standard library, and the named points (`segment.write`,
    `segment.sync`, `workflow.mid_append`, `range.publish`, `dirsync`) are where a test makes them fail. A failure
    of a rename or of the sync of a segment's directory cannot be injected in Rust for now; the code paths for them
    are ported and are not exercised by a test.
51. **One owner instead of two mutexes.** Go guards the sealed IDs, the index cache and the pins with `mu`, and loads
    cold indexes under `indexLoad`, so that readers can run beside the writer. `SegLog` is one value with exclusive
    access; the node that owns it supplies the locking when it is ported. A sealed index is shared as an `Arc`.
52. **The index file of a sealed segment is written before `roll` returns.** Go does that when `sealAsync` is off,
    which is how its tests run; the engine turns it on and writes the file in the background, waiting for it on
    close. The file is a hint that is rebuilt when missing, so what a store holds after `close` is the same.
53. **The log's state is private,** read through `ids()`, `active()`, `state()`, `counters()`, and a segment's through
    `id()`, `end()`, `torn()`, `last_frame()`. Only the log appends to a segment, so that a failed write always
    stops the log. Go's `publishBuf` and `bytes` are fields of the log here too, for the node's write path.
54. **`segmented_node.go` is one module.** `rangeBytes`, `readSegmentRange`, `checkSegmentRange`,
    `ensureSegmentRange`, `writeSegmentRange`, `partialMarker`, `clearAbandonedInit` and `abandonedFirstInit` came
    with row 5. The methods of `Node` (`openSegments`, `segmentRecord`, `segmentPrior`, `segmentRoll`,
    `segmentAppend`, `segmentBatch`, `segmentCommit`, `segmentRetain`, `readSegmentPage`) came with row 6, as
    methods of the node's state that take the segment log beside it.
55. **`PrepareIDFilters` for the log.** `SegLog::prepare_id_filters` is the body of the Go method after the node's own
    checks (closed, not segmented). Go stops between segments when its context is cancelled; the log asks its
    caller before each segment, and the node answers from its context.
56. **Errors.** `SegError` has `Corrupt` for Go's `CorruptLogError`, `CorruptLog` for `ErrCorruptLog` with other
    words, `Uncertain` for `errSegUncertain`, `Write` for "segment write: ", and `Failed` for the error a stopped
    log repeats. Texts are Go's, with Rust's wording where the system's own words appear.

## The node

57. **The node is shared behind an `Arc`.** Go's publish queue drains on a goroutine that outlives the call that
    started it. Rust's drains on a thread, which needs the node to outlive the call too, so `Node::open` returns
    `Arc<Node>` and `publish` is called on it. Every other method takes `&self`.
58. **One condition wakes every waiter.** Go's stream holds a channel that the next change to its partition closes.
    Rust keeps a count of changes for the node and a condition: any change wakes every waiter, and each looks at
    its partition again, as Go's waiters do after their channel closes. A waiter never misses a change: it reads
    the count while it holds the node's lock.
59. **`legacyOnly` came with the node.** `openNodeFormat` calls `legacyOnly` and `upgradeRequired` (`upgrade.go`) before
    it recovers a legacy journal, so both were ported with row 6. `UpgradeJournal` came with row 8.
60. **Go's context is a deadline, a flag, or neither** (`node::Context`). Go's waiter wakes the moment its context
    ends. Rust's sleeps until the deadline, and one that can be cancelled looks at the flag every 2 milliseconds,
    because a cancellation cannot reach the node's condition. `ctx.Err()` is `Context::err`, with Go's two texts.
61. **`Await` is `wait_for`.** `await` is a reserved word in Rust.
62. **A stream exists once it holds something.** Go's `stream` makes an empty entry for any partition asked about
    and removes it again in four places when it is still empty. Rust makes the entry when a record, a group or a
    retention seed goes into it, so there is nothing to remove. For a segmented store Go keeps a pointer from the
    stream to the partition's state in the log; Rust reads that state where Go follows the pointer.
63. **A key or an ID that is not UTF-8.** Go's `Publish` refuses it with `ErrInvalid`. Rust takes `String`, which
    cannot hold one, so the check has nothing to refuse. The driver never passes one in either engine: decoding the
    request replaces such bytes first.
64. **Where Go's map order decides, Rust goes by name.** Three places: which topic a reopened journal reports as
    "removed or resized", which group of a retention seed is found to be there already, and which floor's fault
    `Retain` reports. Go's answer there changes from run to run; the differential marks such requests `refuses`.
65. **A frame refused during replay keeps its kind.** Go wraps the callback's error (`replay at N: %w`), so opening a
    journal whose frame conflicts answers `conflict`. `JournalError::Replay` carries text only; the node keeps the
    error its callback returned and gives its kinds to the error it reports.
66. **`topology` is not computed.** Go's `Open` stores the SHA-256 of the configuration without the node's own name.
    Only `peers.go` reads it, and `Mesh::new` computes it there (note 121).
67. **A segment is retired in one step, by the node alone.** In Go, `segLog.retire` forgets any segment and unlinks
    its side files, and the loop in `segmentRetain` is what checks that a segment may go and moves the range file
    first; nothing but the node's lock stands between another caller and those functions. In Rust everything in
    the segment layer that changes a file is internal to the crate (`open_seg_log`, a scan that may truncate,
    `create_segment`, the log's `start`, `append`, `roll`, `retire`, `write_segment_range` and the rest), and
    `segmented_node::retire_segment` is one pass of that loop as one function: the oldest sealed segment, every
    record below its floor, the range file moved and durable, the file removed, the directory synced, and only
    then the log's `retire`. Asked for any other segment it changes nothing.
    **What a stopped log still writes.** After a failed append, roll, range publication or directory sync the log
    refuses every further append, commit, roll and retirement until the store is opened again: no log frame, no
    range file and no deletion. One kind of write is still made, as in Go: a sealed segment's index file and filter
    file are caches of what the segment holds, and whoever needs one and finds no valid file rebuilds it from the
    segment and writes it. A read of a sealed segment does that on a stopped log, and `retire_segment` does it for
    the oldest segment before it looks at the floors, so a refusal can write an index file too. A test removes the
    file and requires the same bytes back and nothing else changed, in both cases.
68. **The visitor of `find_ids` gets a reader.** Go's visitor in `segmentPrior` calls `readLocatedRecord` on the log
    it is being called from. Rust's log is borrowed for the visit, so the visitor is handed a `SegReader` that
    reads from the active segment or opens a sealed one. No pin is taken: nothing can retire a segment during the
    visit.
69. **Where Go would stop the process.** `Read` dereferences the record of the entry at a location, and
    `segmentRetain` indexes the log's states with a partition ID from a sealed index. An entry that is not a
    record, or an ID the log does not define, is a nil dereference in Go. Rust returns an error for each.
70. **`Fold` takes a codec.** Go's `Fold` is generic over the state and uses `encoding/json` on it. Rust's takes two
    functions, one that writes the state and one that reads it. `Pipe` is as in Go.
71. **`Notifications` hands out a subscription.** Go returns a channel and a release function. Rust returns a
    `Subscription` with `fired`, `wait` and `release`; dropping it releases it, and a second release does nothing,
    as Go's `sync.OnceFunc` makes sure of.
72. **The publish queue's test hooks are not ported.** Go's queue has `now` and `yield`, which one of its tests sets
    to drive `gather` without the clock. Rust's `gather` reads the clock and yields the thread. `write_queued`,
    which decides how a group is written, is tested directly.
73. **`close` returns no error.** Go joins the errors of closing the segment log, the journal and the journal file
    the last retention replaced. Rust closes them by dropping them, which reports nothing.
74. **A journal file that holds only a marker is not "unrecovered".** A segmented store keeps its format marker in
    `journal.v1` and never replays it. `Journal::check`, which `Retain` and a legacy batch ask as Go asks
    `j.failed`, reports a failed write and nothing else. The first version reported note 48's refusal too, and
    retention on a reopened segmented store was refused; the `store-kills` trace found it.
75. **The zone of a time at the year edge** is kept since row 7 (note 43), which brought the first path that writes
    again a record it read.
76. **`verify` is row 8.** `VerifySegments` is in `backup.go`. The driver named row 5 for it before.

- **A record can be asked for by its ID, and Go has no such call** (`Node::read_by_id`). It answers from the index
  a publish asks for a record stored before: the fingerprints of a legacy stream, the ID indexes and filters of
  the segments. It gives the retained record published with exactly that ID, or nothing when no record has it or
  retention has removed it. No wire request reaches it and Go is not changed. A test counts the records read: one
  for a record found, none for an ID that is unknown or gone. In a segmented store that one read runs forward from
  the nearest indexed position, which is the same cost as a read by offset, so it is not a scan. A fingerprint
  collision adds a read: the record that shares the fingerprint is read, its ID is compared, and the lookup goes
  on. No test provokes one.

## Retention of a legacy journal

77. **The staging file.** Go's `os.CreateTemp(dir, ".retention-*")` makes a file for its user alone under a name that
    ends in a random number. Rust makes `.retention-<number>` the same way, with a number from the clock and the
    process ID, and tries another when the name is taken. The name is never read back: the file is renamed over the
    journal, or removed when retention fails. A process killed during retention leaves it, in both engines, and
    nothing removes it. The differential compares such a file by its content (`scripts/differential.py`, `tree`).
78. **One journal, with its file replaced.** Go builds a second `journal` on the staging file and hands it the lock
    of the first. Rust keeps the one `Journal` and gives it the new file and its end (`Journal::replace`), which
    returns the old file. The old file stays open, cut to one fence frame, until the next retention or the close.
79. **A failure after the rename** stops the journal with Go's two texts, without the words a failed write gets:
    `JournalError::Replaced`. Go joins that error with the error of closing the file an earlier retention replaced;
    Rust's close of that file reports nothing (note 73).
80. **The streams are replaced as a whole.** Go copies each rebuilt stream into the stream object the node already
    holds, because waiters hold it. Rust's waiters hold nothing of a stream (note 58), so the map is replaced and
    every waiter is woken once.
81. **Receipts are bound to their inputs and fail closed** (`scripts/rust_receipts.sh`). `environment.txt` names
    the commit, its tree, whether the working tree was clean, whether `Cargo.lock` is the committed one, and the
    versions of Go, Rust and `subtle`. `drivers.txt` has the SHA-256 of the two drivers the comparisons ran, and
    `still-clean.txt` checks after every other part that no tracked file changed and no new one appeared. Every
    cargo command runs with `--locked`. `status.txt` has the exit status of every part; the Go driver against
    itself counts each of its six runs, and both streams of every part are kept. Each file is staged, copied into
    place and compared, and ends with a line naming itself; a file that cannot be written or does not read back
    ends the run with status 3. Otherwise the script exits 0 only when every part passed and nothing is NOT_RUN,
    so on a machine without the pinned Go, and for as long as a pairing of the two engines differs, it exits 1 and
    says where.
82. **Why an example does not compile** (`scripts/rust_private_calls.py`). rustdoc accepts a `compile_fail` example
    that fails for any reason. Each of the 21 examples of `lib.rs` names, in its first line, the private item it
    calls. The script builds them as one new file and requires for each example exactly one error within its lines,
    a privacy error, naming that item. It creates its file under a name nothing else has and refuses to start while
    a file of an earlier run is there.
83. **A foreign journal is rewritten as Go rewrites it** (`retention-go.txt`, 34 rows). A record time in another
    zone is written back in UTC; one at either edge of the years keeps its zone (note 43). Go on `main` `f6816266`
    does both when it reads a journal, and Rust leaves the same bytes for every row.

## Backup, migration and the tools for a closed store

84. **A result together with an error.** Go's `InspectJournal`, `RepairJournal` and `UpgradeJournal` return a value
    and an error at once: a refused repair still reports what it found, and a failed upgrade still names the copy
    it made. Rust's return a pair, the report or the copy's name and a `Result<()>`.
85. **The hidden sibling's number.** Go's `os.MkdirTemp(parent, "." + name + ".backup-")` ends the name in a random
    number. Rust ends it in a number from the clock and the process ID and tries the next when the name is taken
    (as for retention's staging file, note 77). A process killed during a backup or a migration leaves the
    directory, in both engines, and nothing removes it. The differential compares it by content.
86. **What a scan's visitor refuses.** The scan of a segment reports a visitor's refusal as text. `scan_retained`
    keeps the error itself beside the scan, so that a context that ended and a corrupt log keep their kinds (as for
    replay, note 65).
87. **The migration writes through the destination's own node.** Go opens the destination with `OpenSegmented` and
    reaches into its segment log. Rust does the same through the node's lock: the source's records, floors and
    groups go in through `segment_append`, `apply_record` and `observe`, and the log is rolled before and after.
    A group's empty state becomes no state, as it does whenever the log state stores one (note 5).
88. **The text of a system error.** Go prints the system's reason in lower case with nothing after it, and
    where the `os` package made the call, the operation and the path before it:
    `stat nowhere/journal.v1: no such file or directory`. Rust's own text for the same error is
    `No such file or directory (os error 2)`. `errors::go_io_text` takes the number off and lowers the first
    letter, and `errors::named` puts the operation and the path in front. Every error of the journal and of the
    segment log is printed with the first. The second is used where a comparison with Go reaches: the journal
    file's open, the directory's own open for its sync, the journal an inspection looks for, the staging directory of a backup or a migration (whose
    missing parent is reported as `os.MkdirTemp` reports it), `RANGE` and the segments it names, the files of the
    workflow log, each step of writing `RANGE` (its rename with both paths, as Go's `*LinkError`), every removal, and
    the configuration file of `dost-storage`, and every sync, truncation and rename (note 104). Elsewhere an
    error of the system has Go's reason and no path. No reply of any differential trace differs between the engines as bytes: `backup-kills`, which
    had five such replies in each format, has none.
89. **Inspection, repair and upgrade are compared with Go on 461 journal files** (`repair-go.txt`, 1,844 rows): the
    report, the refusals, the journal afterwards and the file left beside it, byte for byte.
90. **A copy that ends early.** `copyDurably` uses `io.Copy` on a section of the journal, which copies what there
    is if the file is shorter than its size said. Rust's loop does the same.
91. **The two command-line tools.** `dost-repair` and `dost-storage` are binaries of `dostoevsky-cli`; what they do
    is in `repair_tool` and `storage_tool`, which take the arguments and the streams, so the tests call them.
    `goflag` reads flags as Go's `flag` package does: one or two dashes, `-name=value` and `-name value`, a
    boolean that takes no value unless it is given with `=`, `--` and the first argument that is not a flag ending
    the flags, Go's messages for a flag that is not defined, a value that is missing and a boolean that does not
    parse, and Go's usage text. `dost-repair` ends with 0, 1 or 2 as Go's does; `dost-storage` with 0 for `-h`, 2
    for a flag it cannot read and 1 for every other failure. `scripts/cli_compare.py` runs each tool beside Go's,
    from a link of the same name and each on its own copy of the same directories, over 275 command lines: 123
    for `dost-repair` and 152 for `dost-storage`. It compares the exit status, standard output, standard error and
    every file left anywhere in the engine's own directory, the working directory and what a case writes beside
    it. The numbered names (`journal.v1.damaged-N`, `journal.v1.pre-upgrade-N`, `.NAME.backup-N`) are matched by
    what they hold, and two of them in one directory stay two. The cases with names that are not UTF-8 are skipped
    only where making such a name fails with `illegal byte sequence`; the last line then says they are not
    covered, and `--all-cases`, which the receipts pass, makes that a failure. `make tools-compare` runs it, on the binaries Cargo
    reports it built, and it is a part of the receipts. The upgrade diagnostic says
    `dost-repair -data DIR -upgrade`, as Go's does, and this build has that tool.
92. **Signals in `dost-storage`.** Go ends the context of the work on an interrupt or a termination signal
    (`signal.NotifyContext`), so a long scan stops where it looks at the context, the staging directory is removed
    and the node is closed. Rust installs a handler for the same two signals that sets a flag, and a thread that
    looks at the flag every two milliseconds and cancels the context. What each signal did before is kept and put
    back before the node is closed, as Go's `stop` runs before its `Close`: a signal that was ignored is ignored
    again, which is what Go's runtime does with one that was ignored when the process began. Go's runtime cannot
    fail to take a signal. The system call can: then the signals already taken are given back, the node is closed
    and the tool ends with 1 and `watch for signals:` and the system's reason, words Go has no occasion for. The
    test is alone in `tests/signals.rs`, so in a process of its own. `tests/signal_cleanup.rs` starts the built
    tool on a legacy store of 32 records of a megabyte, for a migration and for a backup, and stops it at once (`SIGSTOP`). It lets the tool
    run a quarter of a millisecond at a time and looks at the directory each time the tool is stopped again. When
    the hidden directory of the destination is there and holds less than half of the source's bytes, the tool is
    held inside a copy with more than half of it to do, and the copy looks at its context before every record or
    every 128 KiB; the signal is sent to the stopped tool and it is continued. The tool ends with 1 and
    `context canceled`, and neither the destination nor the hidden directory is left. If the tool went past the
    half, or finished, within one such while, the work is begun again with a while a quarter as long, twelve
    times at most. The tool is changed in nothing for this: it has no point at which it waits to be told to go
    on, and neither has Go's. The test kills the tool if it has not ended and waits for it however the test
    leaves; a tool that ends on its own without a finished destination fails the test at once, and no wait lasts
    more than a minute. Go's tool does the same, run by hand on the same store. The comparison of the
    tools sends no signal: when one arrives relative to the work is timing.
93. **The words of a JSON error are go1.27.0's.** A text that is not JSON is refused in the words of that release's
    `json.Unmarshal`: the character that was not expected and where the scanner was
    (`invalid character 'x' looking for beginning of value`, `... in literal null (expecting 'l')`,
    `... in numeric literal`, `... in string`), the escape that is not one (``invalid escape sequence `\q` in
    string``), `exceeded max depth`, or `unexpected end of JSON input` for any text that ends early, whatever it
    ends in. A byte above 0x7F is spelled `'\xNN'`. An escape is shown between backquotes as it stands, or quoted
    as `strconv.Quote` quotes it when it holds a backquote, a space, U+FFFD, or anything that does not print or is
    not UTF-8; for `\u` it is the six bytes from the backslash, or as many as the text has. A value of the wrong
    kind is refused with a path: the type the text is bound to, then each name on the way as the text wrote it,
    with a member's key or an element's place among them and without the embedded structs
    (`json: cannot unmarshal string into Go struct field entry.Record.Number of type int`,
    `... into Go struct field entry.Seed.Groups.g.Next of type int64`). An element of a list is not called a
    struct field (`... into Config.Nodes.0 of type string`), and a text that is not an object is refused with the
    type alone (`... into Go value of type dostoevsky.entry`). Go 1.24.7 worded 3,785 of the 14,186 rows of
    `json-errors-go.txt` otherwise; the file holds go1.27.0's, and `tests/json_error_vectors.rs` replays every
    one. Two things keep other words. An error from a field's own decoder, a time or base64 text, is Rust's. And
    the conformance driver's requests are bound with the same helpers but under the field's bare name and a
    general type, as before: no case and no trace compares those words.
94. **The workflow log.** `WorkflowLog` holds the node and, under a mutex, the witness in memory, the running
    digest and the function that makes a new witness durable. Go keeps those three in the log and writes them
    under the node's lock; Rust takes the node's lock first and the mutex inside it, in `publish_batch` and at the
    end of opening, and nowhere else. Go's `persist` field, which its tests replace, is a boxed function that the
    tests inside the crate replace. Go keeps a 32 KiB scratch array in the log for hashing; Rust allocates it for
    each call. The digest is `dostoevsky-format::sha256::Hasher`, written to in pieces, whose `sum` does not end
    it, as Go's `Sum(nil)` does not. The names of the segment directory are read and sorted, which is the order of
    Go's `os.ReadDir`; a name that is not valid UTF-8 is no segment's name in either engine. `Inner::bare` and
    `Node::over` build the node the log holds, and `write_range` writes `RANGE` for a given last segment where Go
    builds a segment log by hand to pass to `writeSegmentRange`.
95. **The workflow log is compared with Go on 1,240 directories** (`workflowlog-go.txt`): each row holds a
    directory, the steps done to a log on it, what each step gave, and the directory afterwards, and Rust must
    give the same outcomes, error texts included, and leave the same bytes in every file. The clock and the
    randomness are fixed by the seam in both, so the identity, the witness and the segments are the same bytes.
    The rows cover what Go's own tests cover (a witness that fails, or is written and reported as failed, with and
    without a roll; damaged evidence; adoption of an older store, whole and damaged; a foreign witness; a missing
    successor) and every point of the seam at which a write, a roll or an opening can fail, on each pass.
    Opening a store syncs every directory above it up to the mount point, through the point `dirsync`, before
    anything else (`mkdirDurable`), and how many there are depends on where the temporary directory lies. So a
    fault at an opening is counted from the opening's own work (the step `armopen`), and a failure of the syncs
    above has rows of its own, for the first and for the last of them (`armabove`). The writer and the replay each
    find the number by arming `dirsync` and calling their engine's `mkdirDurable` until it passes. The writer
    gives the same rows with the temporary directory two, three and six directories below its mount, and the
    replay passes at two, three, four and six. A replay that reads and one that refuses run on stores with a witness and
    without, a batch holds 1024 items and is refused at 1025, and a tree may hold a directory with nothing in it,
    for the rows whose stray successor or staging name is one. Those failures are errors returned in the
    process. A process killed at the same points is driven by the `wf_` requests: note 102.
96. **Text that is not valid UTF-8 in a store another program wrote.** Go carries a key, an ID, a topic or a group
    name from a segment in a string, whatever its bytes, and go1.27.0 writes U+FFFD for each invalid byte when
    the string goes into JSON. `String::from_utf8_lossy` gives one U+FFFD for a multibyte sequence cut short,
    which is two or three bytes. `gojson::to_string_like_go` replaces byte by byte, and the export of a backup and
    the records read from a segment use it. `foreign-text-go.txt` holds eight such stores and the journal Go
    exports from each, and `tests/foreign_text.rs` requires the same bytes. A run of `regenerate.sh` under go1.27.0 changed
    no row of it.
97. **Receipts are bound to what was published.** `scripts/rust_receipts.sh` takes the SHA-256 of each file as it
    writes it and keeps it in the run's own directory. At the end each file is read once more, and that copy must
    have the digest: a file changed after it was written fails the run with status 3, as one cut short does. The
    self-test changes a published file without shortening it. The run also builds the two tools of both engines,
    records them by content beside the drivers, and compares them (`tools-compare.txt`); `status.txt` has twelve
    lines.
98. **Every file of a store is reached through Go's `filepath.Join`.** `Join` cleans the path it makes: a `..`
    takes the name before it away in the text and is never given to the system. After a symbolic link that is
    another directory than the one the system reaches: with `link` pointing at `other/sub`, `link/../store` is
    `store` to Go and `other/store` to the system. `journal::join` is `Join`, and it is used wherever Go uses it:
    for the journal, its lock and `.journal.tmp`, the segment directory and everything in it, the files of
    retention, of a backup's staging directory, of repair and upgrade, and of the workflow log. `journal::dir_of`
    is `filepath.Dir`, used where Go takes the directory of a cleaned path (retention, the witness, the parent of
    a backup). The directory that is synced is the one the files were made in: `journal::sync_path` is Go's
    `syncPath`, used when a journal is opened, by the copy of repair and upgrade, by segmented initialisation and
    the clearing of an abandoned one, and for the workflow log's identity. `tests/joined_paths.rs` opens a node of
    each format and a workflow log and repairs a journal through such a path and requires the other directory
    untouched; `tests/synced_directory.rs` and `sync_path_tests.rs` use a path whose spelling leads nowhere, so a
    sync of the spelled directory fails; the comparison of the tools has both layouts.
99. **An argument of a tool is bytes.** Go's strings hold whatever bytes the system gave. The tools keep each
    argument as an `OsString` through the flags and into the system calls, so a directory, a configuration file
    or a destination whose name is not UTF-8 is the one that was named, and what the tools themselves print of a
    path or of a flag is its bytes. One thing differs: an error that the engine words, and that names a path,
    holds the path as text, with U+FFFD for each byte that is not UTF-8, where Go prints the bytes:
    `stat none\xff/journal.v1: no such file or directory` in Go has `none` and U+FFFD in Rust. The directory
    acted on, the exit status and everything else are the same; the comparison of the tools has no case that
    prints such an error, and none was left out for any other reason.
100. **Go's `os.Remove` removes an empty directory too.** It unlinks the name, and if that fails removes it as a
    directory; of the two errors it keeps the second, unless the second only says the name is no directory.
    `journal::remove` does the same and is used wherever Go removes: the leftovers of a segment's creation, a
    retired segment's files, an abandoned initialization, a retention's staging file, and the stray successor a
    workflow log finds when it opens. With an empty directory under such a name both engines open the store; with
    one that holds something both refuse, in the same words.

## The workflow store

101. **The store has one owner thread.** Go's `Store` is served by one goroutine that reads commands from a channel
    of 16. Rust's is served by one thread that takes them from a queue of 16 under a mutex, with a condition
    variable for a command arriving, for room being made and for the owner stopping. The owner takes the first
    command and then only those already waiting, at most 32, stops taking when what they staged passes three
    megabytes or 992 transitions, appends the group as one write, and answers each command after it. A failed
    write is kept: every later command is answered with it and nothing more is applied. Commands still waiting
    when the owner stops are dropped, and their callers see the store closed, as Go's `select` on `stopped`
    gives. A command is a boxed closure over the state; what it returns besides an error travels through a cell
    the caller reads after the answer. Go's `appendGroup` hook, which its tests replace, is a boxed function the
    tests inside the crate replace. Each queue is a set ordered by due time and then run name, where Go keeps a
    heap with that order: only the least element is ever looked at. A run's value, a transition's data, its steps
    and its attributes keep whether they are nil, because Go writes `null` for nil and the bytes are compared. An
    event's data is bytes, since a failure need not be UTF-8. `poll` takes whole milliseconds where Go takes a
    `time.Duration` and uses its whole milliseconds. Two things Go does in an order that is not defined have one
    here: the attributes of a start are checked in the order given, so of an attribute name that is not a label
    and attributes that are too large together the first met is reported; and a `Store` dropped without `close`
    leaves its owner waiting, as Go's is left. The store syncs no directory of its own: every sync is the workflow
    log's, and those go through `journal::sync_path` where Go syncs a cleaned path.
102. **The store is compared with Go through the driver.** The eight `wf_` requests are performed as
    `cmd/dost-conform/workflow.go` performs them. All 64 conformance pairings of the workflow cases pass, each
    engine opening what the other wrote, the kill and rollover cases among them. Three differential traces of a
    new format, `workflow`, send 532 requests: every request of the store with what it keeps and what it refuses,
    then a start and a two-transition poll killed and failed at each point of a write, then the same while a write
    starts a second segment. Go and Rust give the same bytes for every reply, the error texts included, the same
    kill lines, and the same bytes in every file. The traces name the tokens the polls return: with the seam's
    inputs fixed they are the same in every engine and every run. The tests inside the crate are the Go
    package's that need no second process: adoption, the commit points as failures, fixed inputs, grouping,
    the payload budget, the fence after a failed write, signals, a last write that is damaged or cut short
    before and after the marker covers it (`TestWorkflowGroupCrashImages`), and 32 workers that poll together
    for one run (the scenario `competing-workers` of `TestActivityConformance`). The other five scenarios of
    that test lose a start, a lease, a finish or a failure and open the store again; they have no test of
    their own in the crate and are reached through the conformance cases and the traces, which kill the
    driver at each point of a write.
103. **`dostoevsky-workflow` depends on `dostoevsky-core` and `dostoevsky-format`, and `dostoevsky-cli` on
    `dostoevsky-workflow`.** The two manifests and `Cargo.lock` say so; no outside crate is added. The three
    errors of the workflow package are kinds of the engine's error, in the order of the driver's table.
104. **A sync, a truncation and a rename name the step and the path.** Go's `File.Sync`, `File.Truncate` and
    `os.Rename` give `sync store/segments: input/output error` and `rename A B: input/output error`. `sync_file`
    takes the path the file was opened by and says the same, and so do the truncations and the renames that
    publish a segment, an index, a rewritten journal, a backup, `RANGE` and the workflow metadata. A segment keeps
    the path it was opened by; one it created keeps its staging name, `seg-N.tmp`, because the handle Go keeps
    was opened by that name, and a later sync of it says so in both engines. The data sync of an append on Linux
    is `fdatasync` called directly in Go, whose error is the reason alone, and stays so here; where the system
    has no such call both fall back to the full sync and its named error. With each sync and rename that opening
    a workflow store makes failed in turn by the system (`EIO`, injected at the call), on a new store and on
    each of the 22 states a kill leaves, 106 failures in all, the two engines leave the same tree and give the
    same replies as bytes, once the scratch directory each ran in, which the error of its own sync names, is
    written the same for both.
105. **A close is checked where Go checks one.** Dropping a `File` discards the result of the close.
    `sync::close_file` closes the descriptor and reports `close PATH: reason`, and `sync::closing` gives it the
    place Go gives it: after `RANGE.tmp` is written and before `RANGE` is published, so that a store whose
    staging file does not close is refused and `RANGE.tmp` is left, as in Go; after the staged workflow metadata,
    a cut tail, a repair copy and a backup's journal; and after the sync of a directory. Where Go keeps the first
    error the close's is reported only if nothing failed before, and where Go joins them both are, one to a line.
    Not checked, where Go does check: the closes of the journal, of its lock and of the active segment's handle
    when a node closes (note 73), of a journal a retention replaced, and of the segment handle the workflow
    log's rollover closes. Those files are dropped, and an error of their close is lost. With one of those
    closes made to fail, Go reports the error in the reply to the close and Rust answers that the close went
    well; the files are the same. The gate's failure injection on Linux counts 79 such runs: 64 for the journal
    and its lock and 15 for a segment's handle at a node's close.
    The close of each segment that a backup, a migration or a verification has scanned is checked, as Go's
    `scanRetained` checks it: a backup whose segment does not close is refused with `close PATH: reason`. Before,
    Rust completed a segmented backup that Go refused. No kept test makes that close fail.
106. **A lease is at most what Go's duration holds.** `Poll` takes a `time.Duration`, a count of nanoseconds, so
    its milliseconds are at most `i64::MAX / 1_000_000` (`store::MAX_LEASE_MILLIS`). `Store::poll` takes
    milliseconds and refuses more as invalid before the command reaches the owner. The deadline is a checked sum
    made at the top of each pass of the poll, before that pass writes; with the clock a count of nanoseconds and
    the lease bounded it cannot overflow, and if it did the poll would be refused as invalid where Go's sum
    wraps. The sums with a step's backoff wrap as Go's do: a backoff is at most 2^45 when it is registered.
107. **Attributes are a map.** Go's `StartOnce` takes `map[string]string`. `Store::start_once` takes pairs, and
    of pairs that repeat a key the last is the key's value. The pairs are folded before they are checked against
    the label rule and the size limit, compared with an earlier start, or written, so a store answers the same
    request the same way before and after it is opened again.
108. **A panic in the owner ends the process, and no caller is answered.** A panic in Go's owner goroutine ends
    the process with status 2, and no caller receives anything. A command and the append of a group each run
    under `catch_unwind` inside the owner's loop, whose frame holds the answer sender of every caller it has
    taken; a panic there is reported in Rust's words and the process exits with 2 before the loop regains
    control, so no sender is dropped first. A panic of the loop's own unwinds it and drops the senders it holds,
    and then ends the process the same way; a caller whose sender went without an answer waits for an owner that
    stopped by a close, which this one did not, and is never answered. No destructor of another thread runs. The
    text on standard error is Rust's and not Go's.
    All three panics are tested in a second process, ten times each: a command's, an append's and the loop's
    own. For the last, a test build of the loop calls a function of the tests on each pass, after the append and
    with the senders of its group in hand, and holds a value declared before those senders whose drop during a
    panic waits a fifth of a second; a caller that returned on its dropped sender ends the process with its own
    status in that time. With `call` changed to return there, the test fails each time. A further test drops a
    waiting caller's command without a panic: the caller is not answered while the store is open, and is told
    `closed` once a close has stopped the owner. Outside a test build the loop is as it was.
109. **A receipts directory is claimed by a file, not by `mkdir`.** `scripts/rust_receipts.sh` refuses a path where
    anything is, makes the directory, and then creates `claimed` inside it under the shell's `set -C`, which opens
    with `O_CREAT|O_EXCL`: of any number of runs that reach that open, the system gives the file to one, and only
    that run writes receipts. Whether `mkdir` tells one caller or several that it made the directory no longer
    matters; with the earlier claim and a `mkdir` that reports success for a directory that is there, every round
    of eight callers had more than one winner. `claimed` stays in the directory and is committed with the
    receipts: a run that saw no directory before the winner made it can come to the file at any time after. The
    self-test runs 200 rounds of eight with the system's `mkdir` and 200 with such a stand-in, and
    `scripts/rust_receipts.sh --claim-probe` runs 3000 of each.
    The stand-in is a shell function named `mkdir` that calls the system's program by its path, read once with
    `type -P`. It first called `command mkdir -p`, and under the bash 3.2.57 of macOS every round with it had no
    winner: each of the eight callers is a group that runs in the background, and there that bash replaces the
    caller with the program `command` names, so the caller ended inside its `mkdir` and never came to the claim.
    The claim was not at fault; the system's `mkdir` gave one winner in every round. The self-test now shows the
    stand-in to be one before it uses it: the system's `mkdir` refuses a directory that is there, the stand-in
    reports success for it, and a caller in the background goes on after it.
110. **The receipts' own directory is not a change to the working tree.** The claim writes `claimed` before
    anything is read, so a run into a directory inside the checkout saw its own directory as one path that differs
    from the commit, said `NOT_RUN: a clean working tree`, and ended NOT COMPLETE with every part passed; the
    receipts of an earlier commit of this row carried that line. The reading at the start now leaves out that directory, as
    the reading at the end already did, and nothing else: any other path that differs counts, and the self-test
    checks both. A reading that fails ends the run with status 3. The directory is left out by its name as it
    is spelled (`:(exclude,literal)`): a `*` in the name does not leave out a path beside the directory that
    the name would match as a pattern, which the self-test checks with a directory named so and a file beside
    it.
111. **Directories are listed, made and removed as Go's `os` package does it** (`goos`). Two differences showed
    when the gate failed single system calls under both engines.
    A close of the segment directory that fails ended Rust's process with status 101: the standard library's
    `ReadDir` panics when it is dropped and `closedir` reports a failure. Go's `os.ReadDir` does nothing with what
    that close gave. `goos::read_dir` lists with the system's `opendir`, `readdir` and `closedir`, drops the
    close's result, and gives the names sorted, as Go does. The type and the name of an entry are read at their
    places in the system's `struct dirent`, which are written down for Linux on x86-64 and ARM64 and for
    macOS; a test compares the listing with the standard library's for names of every length. On any other
    system the standard library lists and removes, as before. The whole directory is read before anything is
    done with a name, as in Go; the standard library gave the names one at a time, so a leftover could be
    removed before a later read failed.
    Opening a store asked the system to make directories that were there: `create_dir_all` calls `mkdir` and
    reads the refusal. Go's `os.MkdirAll` looks first and calls nothing for a directory that is there, so with
    that `mkdir` failing Go opened and Rust did not. `goos::mkdir_all` is Go's: it looks, goes up to the first
    parent that is there, makes what is missing, and takes a `mkdir` that failed for a directory another made
    meanwhile as no failure. Its error is Go's, `mkdir PATH: reason`, and a file in the directory's place is
    `not a directory`, not `file exists`.
    `remove_dir_all` lists with the same `ReadDir`. `goos::remove_all` is Go's `RemoveAll`: the name is first
    removed as a file or an empty directory; failing that, the directory above it is opened, and everything
    after goes down from that descriptor. A name is unlinked relative to the open directory that holds it
    (`unlinkat`), and a directory is entered by opening it relative to its parent, as a directory and without
    following a link (`openat` with `O_DIRECTORY` and `O_NOFOLLOW`), and listed through that descriptor. A link
    put where a directory was while the removal runs is refused or unlinked, and what it leads to is not
    entered; a test puts one there at that moment. Nothing is done with what the close of a directory gives,
    as for a listing. The first failure is reported as Go names it, `unlinkat PATH: reason`. Go reads 1024
    names at a time and opens the directory again while more are left; here every name is read before the
    first is removed. The numbers of the flags are written down for Linux on x86-64 and ARM64 and for macOS,
    and a test opens a directory, a file and a link with them. The two trees that are removed are the store's
    own, an abandoned first initialisation and a backup's staging directory.
    `tests/directories.rs` reads the sources of every crate and fails if anything but `goos` and the tests calls
    the standard library's `read_dir`, `remove_dir_all`, `create_dir_all` or a recursive `DirBuilder`.

## The wire server

112. **The server has seven threads, whatever its connections, and no crate was added.** Go has two goroutines
    for each connection and one for each READ and POSITION request until it is answered, and its runtime
    parks each until its connection can be read or written. The first form of this server had a thread
    wherever Go has a goroutine: at the default limits 1024 connections with two threads each and 4608 read
    tasks, about 6,700 threads, and 6148 were counted under load where Go has 8. Now one thread waits for
    every connection at once, with the system's own list of what is waited for (`epoll` on Linux, `kqueue` on
    macOS; `sock::Many`), and gives each its turn (`turn`). A connection is no
    thread but a record of where Go's reader would stand, a `Phase`: in the HELLO, between frames, in a
    header, waiting for the window or for bytes of the request pool, in a body; and what Go's writer does is
    the other half of the same turn (`conn`). One thread applies the writes (`sequencer`). Four run the READ
    and POSITION requests, each of which is a task that remembers where it stands, and one looks after every
    read that waits for a record (`reads`). The thread that calls `serve` serves its listener, as before.
    `DEPS.md` had expected `tokio` here; nothing outside the workspace is used.

    **Nothing in a turn waits.** A connection's socket does not block. Where Go's reader would block, the
    turn ends and the loop waits for that connection among the others: for bytes, for room to write, or for
    nothing of the socket at all while the frame waits for the window or the pool. A connection that waits
    for nothing of its socket is taken out of the system's list: the system reports the end of any descriptor
    it is given, asked or not, and would report such a connection without end. The pools do not wait either: one
    who cannot have the bytes takes a place in the queue, in arrival order as in Go, and is told when they
    have been taken for it (`Pool::take_or_wait`); a frame whose time is up, or a task whose connection has
    closed, gives the place up. Another thread that has something for a connection (a reply, bytes of a
    pool, a close) tells the loop through a pair of sockets, with one byte at most unread.

    **A read that waits holds no thread and does not sleep in the store.** The store tells of every change
    (`Node::on_change`), and after a change the one waiting thread asks it, for each partition somebody waits
    on, whether the lowest offset waited for is there (`Node::at_end`); a higher offset cannot be there before
    a lower one, so a change costs one question for each such partition and one more for each read it ends.
    The reads are kept by their deadlines as well, and the thread sleeps until the earliest. A read comes to
    wait after it has asked the store itself, and the thread asks again for its partition when it has been
    put among the others, so a record that came between the two is not missed. A connection that closes
    takes its reads out of the wait at once. When nobody waits, a change costs the server one look at a
    counter.

    **What differs from Go in time, and from nothing in the protocol.** The requests that read the store, of
    all connections, are run by four threads: a fifth that Go would run at once waits here until one of the
    four has its answer from the store. A task holds a thread only while it asks the store or reads from it,
    not while it waits for a record or for the reply pools. One loop reads and writes for every connection,
    so a connection waits its turn behind what the others have to read and write; a turn is 256 steps at
    most, about 64 frames, and then the others have theirs. The loop first waited with `poll`,
    the call the two systems share, which names every connection to the system at every wait: a connection
    that was held and silent cost every publish of the others (measured with 500 and 980 held: a fifth and a
    third of the rate of one producer, where Go lost nothing). Now the system keeps the list, the loop tells
    it only when a connection begins to wait for something else, a wait reports those that have something,
    256 at most at once, and the deadlines are kept in their order, so that the wait's end is the first of
    them. A system that is neither Linux nor macOS has no such list here: there the loop sleeps five
    milliseconds and gives every connection that waits its turn. **Four and 256 are chosen numbers, not
    measured ones.** The HTTP server of the
    gateway and the mesh (`http`) is not on a loop: it still has a thread for each connection, 1,024 at most
    (note 120).
113. **Go's deadlines are instants a phase holds; for the HTTP server they are made from the system's
    time-outs** (`conn`, `sock`). Go sets an instant on a connection and may move it from another goroutine
    while a read waits. On the wire server each phase of a connection holds the instant it must end by: the
    authentication's, the frame's, the idle time's, the second a reused id is given, the reply's. The loop
    waits no longer than the earliest of all connections and gives the connection its turn then. An idle
    connection is closed when Go closes it; the first form looked every 200 ms and could be that much late.

    The HTTP server and the client (`http`), which have a thread for each connection, read and write with a
    deadline through `Sock::read_within` and the writes beside it: a read or a write is given its deadline
    and asks the system for what is left. **Such a read waits in `poll` first,**
    on Linux and macOS, for no longer than it may, and reads only when there are bytes, the end or an error to
    find; the socket's time-out stays set as a second limit. The reason is a measurement on macOS: a read
    with a time-out of two seconds, of a socket that another holder shut down meanwhile, had not ended after
    thirty, twice in three runs of the crate's tests beside each other and never when run alone or on Linux.
    A read whose limit does not hold would keep a connection's thread. `poll` keeps its time by itself. Why
    the time-out did not end the read is not known. A write still has only the socket's time-out; no write
    has been seen to outlast it, and none was asked. The wire server's own reads and writes never wait, so
    neither time-out is theirs.
    **Four things a review of the loop found, repaired after it:** a store that panicked under a read or
    position task took the task's thread with it, one of four, and left the task among what a close waits
    for: now the task ends whatever its call into the store does, its connection is closed, and the thread
    goes on (in Go, and in the command, a panic ends the process; a caller of the library keeps its server);
    a test has the store panic more often than there are threads. A turn of a connection that panics is
    caught too and costs that connection, not the loop; nothing is known that makes one panic, and no test
    does. A wake-up byte that could not be written
    for any reason but a full pair left the loop's flag up, and nobody was heard after it until a
    connection had something of its own: the flag goes down again then. A HELLO was read through the
    reader's buffer, which takes what the connection has, up to 4096 bytes a time, so more than the 4106
    bytes of the longest HELLO could be taken from a client that had not authenticated: it is read from the
    connection itself now, byte for byte what the HELLO needs. And on a system other than Linux and macOS the
    wait for many connections refused, so the loop served nobody: there every connection that asks is given
    its turn after 5 ms and finds out by reading or writing; that is still not compiled (note 114).
114. **A listener is not closed to end `accept`** (`sock`). Go closes the listener from another goroutine and
    `Accept` returns. A thread that waits in the system's `accept` is not woken by a close on every system. The
    listener is set not to block, and `serve` waits with `poll` for a connection or for the end of a pair of
    sockets whose other end the server drops when it closes. `poll` and the option that discards unsent output
    (`SO_LINGER`, Go's `SetLinger(0)`) are called directly, with their numbers written down for Linux and
    macOS. On any other system the listener is asked every 5 ms and unsent output is left to the system; that
    was not compiled.
115. **A context that ends is the core's `Context`, and nothing in the server waits on one.** The store is
    given the core's `Context`, which can have a deadline beside its cancellation (`Context::until`), and a
    connection that ends cancels its own. A waiter in the core sleeps on the node's condition, and a context
    that can be cancelled keeps the conditions its sleepers sleep on and wakes them when it is cancelled: a
    waiter is woken by a change, by its deadline or by the cancellation, and by nothing else, as Go's waits
    on the stream's signal and on the context. No waiter looks at its context on a timer. Each sleeper has a
    condition of its own, all of them with the one lock of the node's count of changes; a cancellation wakes
    the sleepers of its own context and no other, as Go's does, and a test has 32 sleepers and one
    cancellation and requires that the others do not wake. A change announces itself to each sleeper's
    condition in turn. **The server no longer has sleepers there:** its waiting reads are kept by the server
    (note 112), so the 4096 announcements for each publish that its first form cost are gone, and what a
    sleeper in the core costs a publish matters to a caller of `Node::read` that waits, of which the server
    is none. (Go wakes only the waiters of the partition that changed; the server asks the store about each
    partition somebody waits on.) A store error is told from a context's end by its text, `context deadline
    exceeded` or `context canceled`, which is how the core makes them. `done` holds what is left of the
    first form: the wake-up the waiting thread sleeps on, and the names of the two ends.
116. **No TLS in row 11.** Go's server takes a certificate and a key and then serves any address. Without them
    the Rust server serves listeners whose address stays on this machine, loopback and unix sockets, and
    refuses any other, which is what Go's does without TLS. In row 11 the command refused `-tls-cert` and
    `-tls-key`; the TLS row gives them their meaning (notes 129 to 134). In
    row 11 `make contracts` told the server cases that the Rust server lacked TLS (`CONTRACT_LACKS`, `--lacks
    rust=tls`), and a case that needs TLS printed NOT COVERED for it; this row has taken the declaration out,
    so those cases are asked of both servers.
117. **The command is in the tools crate.** `cmd/dostoevsky-server` is the binary `dostoevsky-server` of
    `dostoevsky-cli`, where Go's flag parser is, and not of `dostoevsky-server` as the map first said. The flag
    parser has Go's integer flags now. An error is written as Go's `log.Fatal` writes it, after the time of
    day, read with the system's `localtime_r`. A panic in any thread ends the process with status 2, as a
    panic in any goroutine ends Go's. `-listen` takes what the standard library takes as an address, and a
    port with no host or at `0.0.0.0`: either is every address of this machine, in both families where it has
    both and then named `[::]`, as Go listens and names it. A host that is a name with several addresses is
    bound at the first that binds, where Go chooses by its own rules. The texts of errors from listening
    differ from Go's.
118. **A time-out that the system refuses is not an error** (`sock`). macOS refuses to set a time-out on a
    connection whose other side has gone (`EINVAL`). A read with a deadline sets one first, so a client that
    sent its requests and left at once was never read: the connection ended on the refusal. Go's poller has no
    such call and reads what was sent. The refusal is passed over, and the read that follows returns at
    once with what is left and then the end. Linux does not refuse. The wire server set a time-out before
    every read in its first form and sets none on its loop; its test still sends twenty publishes, closes, and
    reads the last from the node. The HTTP server and the client read with a deadline as before.

**The tests that can wait have a limit of time** (`dostoevsky-core/src/testing.rs`, compiled into the tests of
the server and command crates by its path). Rust's test harness has none, where `go test` ends a run after ten
minutes. Every test of the server crate, the node's tests of the core crate, and the tests of the command
crate, those of the memory command among them, call `testing::limit()` first: a test that has not ended 300 s
later is named on standard error (`NOT ENDED within 300 s: ...`) and the run of tests ends with status 124. It
names the test and ends the run; it does not say where the test waits. A new test in those crates takes the
same first line, and `tests/limit_line.rs` of the core crate reads the sources of the server and command
crates and fails for a test of theirs whose first line is another. **Where a test shares a turn, the order
depends on the crate.** In the server and command crates the limit is first and the turn after it, as the rule
has it, so the wait for the turn is counted there. The node's tests of the core crate (`tests/node.rs`) may
take the turn first and the limit in the next line, so that their wait for the turn is not counted; the same
file reads that source too, and fails for a test of it whose limit is neither first nor right after the turn.
The other tests of the core crate that take the limit (six in `src/node.rs`, one each in `src/notify.rs` and
`src/publish_queue.rs`) are not read. The limit's own tests (`tests/limit.rs`) are not read either: one of them
takes the limit late on purpose.
The line is written to the descriptor itself, since the harness keeps what a test prints, a thread the test
started included, and loses it when the process exits. The run ends without any destructor, so a test that
starts a process and guards it gives the process itself to the supervisor (`testing::supervise` takes the
`Child` and gives back a handle), and the processes supervised are killed and waited for before the run ends.
**Nothing sends a signal to a process that has been waited for.** A process's number is its own only until
it is waited for, and may be another process's after. So the supervisor holds each child and no test can wait
for one by itself; a test asks, signals and ends its child through the handle; each of these looks for the
child in the supervisor's list and acts while the list's lock is held; a wait that finds the child ended takes
it out of the list in the same hold; and the supervisor, when a test is late, keeps the lock from its first
kill to the end of the process. A handle finds its child by a registration the supervisor counts, which no
other child has, and not by the number: a handle kept after its child was waited for would otherwise find a
later child that the system gave the same number, and signal or end that one. `tests/limit.rs` of the core
crate tries all three on a process of its own with a limit of 300 ms. No test makes the system give a number
twice, which it cannot be made to do; the same file has a handle whose child was ended, gives it the number of
a later child that runs, as the system might have, and sees that it sends that child no signal, says its own
child is gone, and ends nothing, while the later child's own handle still finds it running. Such a handle can
be made in that file only: it includes the limit's source into a module of its own and adds the one function
there, so the other crates' tests, which compile the same source, cannot make a handle. Only the tool of
`tests/signal_cleanup.rs` is supervised; the other tests that start a process wait for it with no guard.

**The run that waited without end, and what is not known about it.** On macOS one run of the server crate's
tests stopped in `the_client_writes_no_value_that_ends_its_line`: the test had shut both directions of its end
of a pair of unix sockets down (`shutdown` with `SHUT_RDWR`, nothing having been written) and waited for its
helper thread, and the helper's read at the other end, which had no limit of time, was never told. The same
lines had passed in every run before and in the six calls before it in that run. The helper's read now has a
limit and the test closes its end.

**It was seen again, by tests written to ask.** `sock` first had a test that shut one end of 2,000 pairs of
unix sockets down and failed on the first read at the other end that was not ended: in one run of five on macOS
one read waited its whole ten seconds. A second form counted: run alone three times it found 0, 5 and 7 reads of
2,000 that were not told within two seconds, and closing the end told each of them. In one of those runs the
system refused to set a time-out on the reader's socket afterwards, as it does for a connection whose other side
has gone: it knew of the end, and the read in progress had not been woken. **Why is not known,** and nothing here
says whose fault it is. A read of the very socket that is shut down, by another holder of it, was told in every
one of 6,000 rounds run alone. Run beside the crate's other tests it was not: one run had not ended after
300 s, and in the next form, which allows a read with a limit of two seconds thirty, two runs of three failed
on a read that had not ended. That is a read that outlasts the socket's time-out, and the server relied on that
time-out everywhere: note 113 says what was changed for it. The test now reads as the server does.

What follows from it:

- The two tests now count and print (`SHUTDOWN ...`), stop after ten late reads, and fail only on what the
  product relies on: that a reader which was not told is told when it asks again, or at the latest by the close,
  and that a read with a limit ends by its limit (30 s are allowed for a limit of 2 s). This form has run on
  macOS since, beside the crate's other tests, and passed (below).
- Every read the HTTP server and the client make has a limit of time (`read_within`), so a connection that
  is not told ends late and not never, provided the limit holds. On macOS the socket's time-out did not hold
  it, so the read waits in `poll` (note 113), and the second test asks whether that holds. It has run on
  macOS since and passed (below). The wire server on its loop has no read that waits: a connection it shuts
  down is closed in the same step, by the thread that would have read it, and its turn lets it go.
- A caller at the other end of a unix socket that the server has cut may learn of it only at its next read or
  when the server's last holder of the connection lets go.
- **Linux was asked and shows none:** on Linux 7.0.0, aarch64, three runs of the two tests alone found 0 late
  reads in 6,000 rounds at the other end and 0 in 6,000 on the same socket, and the crate's tests beside each
  other ended with 0. So the late reads are seen on macOS only. That is a measurement and names no cause.
- **macOS was asked again with the tests in this form:** one run of the whole crate's tests on macOS 27.2,
  arm64, at this row's head, had both tests pass. So in that run every reader that was not told was told when
  it asked again or by the close, and every read with a limit of two seconds ended within thirty. It is one
  run: it does not say that no read was late in it, how many were, or how late a read can be, and it names no
  cause. The reads that were late before were seen in some runs and not in others.
- TCP has not been asked: no run can listen.
- This stays among the open questions ("Not yet known") until a cause is found. The counts are kept in
  `SHUTDOWN.txt` of every run, so that a rise is seen.

## The mesh, the client API and the gateway

119. **The core knows HTTP as three traits and no socket** (`gohttp`). Go's `Mesh` is an `http.Handler` and calls
    its peers through an `http.Client`, and both are in the root package. `dostoevsky-core` has no network code
    and gets none: `gohttp` holds what a handler sees of a request (`Request`), what it answers (`Response`),
    `Handler`, and `Client`, the one call the mesh makes, a POST with a body and three headers that follows no
    redirect. The server crate has the sockets behind them. A handler builds its whole answer and returns it,
    where Go's writes to a `ResponseWriter`; no handler of this row streams. `gohttp::same_bytes` is Go's
    `subtle.ConstantTimeCompare` for the tokens, written here because the core has no crate from outside.
120. **HTTP/1.1 is written here, and no crate was added** (`http`). The server reads a request as Go 1.27.0's
    does and answers the faults Go's answers itself, in Go's words: a head that is not one (400), one over a
    mebibyte (431), an encoding it does not know (501), a version it does not serve (505), an expectation it
    does not know (417). It reads bodies with a length and in chunks, answers `Expect: 100-continue`, keeps a
    connection as Go does and reads up to 256 KiB of a body the handler left before it closes instead. The
    four time-outs are Go's four fields. The headers of an answer are written in the order Go writes them,
    and a handler's names in Go's canonical form (`Dostoevsky-Id`, whatever the handler wrote).

    **Of two faults in one head, the one Go looks for first is named.** Go's reader of a request refuses, with
    `400 Bad Request` and no more words: a line that is not a header, a name that is empty or holds a byte no
    name may (other than a space), a control byte in a value, a second `Host`, two lengths. Only when the
    whole head has been read does its server look, in this order, at the version (505: any 1.x is served, and
    the one line HTTP/2 begins with, which goes to the handler and ends the connection), a `Host` that is
    missing, a `Host` with a byte no host holds, and last a name with a space in it; each of these is named
    in the status line and the body. So a request of HTTP/3.0 with a line that is no header is a plain 400,
    and one with no `Host` and a space in a name is told of the `Host`. `CONNECT` names a host and a port and
    needs no `Host`; its handler is asked for the empty path. `OPTIONS *` is answered by the server, with
    nothing.

    **The lines of a body in chunks end with a carriage return and a line feed, and with nothing else**
    (`Wire::chunk_line`, Go's `readChunkLine`). The lines of a head may end with a line feed alone, in Go and
    here; the line of a chunk's size may not, and no carriage return may stand in it before its end. After a
    chunk come exactly the two bytes. The size is hexadecimal digits, sixteen at most, with nothing before
    them; spaces and tabs at the line's end are taken off, and then what follows a semicolon. A line is 4096
    bytes at most with its end. A server in front of this one that took a line feed alone for an end, where
    this one did not, would see another request than this one does: Go refuses these lines for that reason,
    and before this note the reader here took them. Go also counts what a sender spends on these lines beyond
    sixteen bytes a chunk and twice the chunk's length, and refuses the body when that passes sixteen
    kibibytes; so does this, counting anew when a body the handler left is read after it, which is one
    reading from the body's start. **The trailers are another matter, in Go and so here** (`Wire::trailers`,
    Go's `readTrailer`): an empty line at once must end with the two bytes; anything else is read as the
    lines of a head are, line feeds alone among them, and is refused unless an empty line that ends with the
    two bytes, after a line that ends with them, lies within 4096 bytes. So `0`, its two bytes, and then a
    line feed alone end a body when a request that ends as it must follows closely, in both engines. The
    client's reading of an answer goes through the same code. The comparison sends eleven such bodies that Go
    refuses and three it takes (note 125). Two are tested here and not compared, because Go's server leaves
    bytes unread when it refuses them and a connection closed over unread bytes may be reset: a size's line
    of 4097 bytes, and trailers longer than 4096.

    **A body is written as Go's writer would have written it.** Go's writer holds 2048 bytes. A handler here
    returns its whole body at once, as these handlers write theirs in one call in Go; so a body of more than
    2048 bytes with no length named by the handler left Go's writer before the length was known, and is sent
    in one chunk, or to a caller of HTTP/1.0 with no length and the connection's end after it. A shorter one
    has its length. A `HEAD` is answered with the length of a body the handler wrote for it, if that was
    short, and never with the body. A handler in Go that wrote a body in several calls would be chunked
    otherwise than here; there is none. A body over the limit a handler set ends the connection, and the
    answer says so (`Connection: close`); a handler that names the connection's fate has it said once, and
    one that says `close` has the connection ended, whatever the caller asked. What
    Go's has and this has not: HTTP/2, TLS, trailers given to the handler and upgrades.
    The client makes one connection for each call and closes it, where Go's keeps connections; it speaks to
    `http://` only, so a peer with an `https://` URL is refused when it is called, and a mesh between machines
    waits for the TLS row. A port that is empty (`http://host:`) is 80 and is not named in `Host`, as in Go.
    The client refuses a header's value with a control byte other than a tab, in Go's words, and so a token
    that would end its line; Go's transport refuses it at the same place, each call, not when the mesh is
    made. An answer whose status is not 200 is given without its body, which is not waited for: Go's mesh
    looks at the status first, and a body that is late or broken must not hide it. That is a deliberate
    difference: Go reads that body and throws it away, and neither engine uses it.

    **A call of the client ends when its context does, at every step, and is not told at once.** Go binds the
    request to its context, and its transport gives up the finding of the address, the connect, the write and
    the read the moment the context ends. Here the system's resolver and `connect` cannot be asked to give up,
    so both are done on a thread of their own (`under`), and the caller waits for it, looking at the context
    every 200 ms; the write and the read look as often. A call therefore ends within about 200 ms of its
    context, not at once, with the context's words where Go has them (`Post "URL": context canceled`). A dial
    has 30 s at most for all of it, the `Timeout` of the dialer of Go's default transport, through which Go's
    mesh calls when it is given no client of its own, and each address has its share of the time left, as
    Go's dialer divides it. **What is left behind:** the thread of a dial that was given up lasts until the
    system answers it, a connect at the end of its share and the resolver when the system's own limit comes,
    which this code does not set; a connection it then makes is closed at once. Go's dialer also tries a
    second family of addresses beside the first after 300 ms; here the addresses are tried one after another.
    The tests give the dial and the write doubles that last until they are let go; no test has the system's
    resolver or a real connect wait, and no test compares these ends with Go's.

    **The host of a peer's URL has three forms, as in Go** (`called`): the name that is dialed has its escapes
    undone and, for an address of IPv6, its zone and no brackets; the port is 80 where the URL names none; and
    `Host` names an address without its zone, and the port only if the URL names one. **A host with a byte
    that is not ASCII is accepted when the mesh is made and refused when it is called:** Go names such a host
    by the rules of IDNA, which are not ported, so a mesh must not be given one.

    **A request ends when its caller goes.** Each request has a context below the server's (`Context::child`,
    Go's `WithCancel`), and one thread of the server waits on the connections whose handlers run (`poll`) and
    ends the context of one whose other side has closed, which it sees without reading (`recv` with
    `MSG_PEEK`). The thread and the pair of sockets it is told by are made with the first watch; if the system
    gives either of them not, that request is not watched and is counted (`HttpServer::unwatched`), and the
    next one asks again. Go reads in the background on each connection; the rule for when is Go's: from the moment the
    whole request has been read, and not for a caller whose next request is there already. A caller that ends
    only its sending is gone too, as in Go. A read that waits, of the client API or of a peer, then ends at
    once and gives up its thread. On a system that is neither Linux nor macOS nobody is watched.

    **A server serves 1,024 connections at one time at most** (`MAX_CONNECTIONS`, or the number given to
    `HttpServer::with_room`). Go's has no such number: a connection costs it a goroutine and costs this one a
    thread. A listener of a full server takes no connection until one ends, so the next ones wait with the
    system and are not refused. **1,024 is a chosen number, not a measured one;** it is a deliberate difference
    from Go, and a constant, not a flag, so that `-h` stays Go's.
121. **The mesh's topology is Go's digest, by construction and by no comparison yet** (`peers`). A peer refuses a
    call whose topology differs from its own, so an engine of each kind in one mesh must compute the same
    SHA-256 from the same configuration. It is taken over the JSON that `config_json` writes for the
    configuration without the node's own name, which is how Go makes it; no vector from Go holds one, and no
    run has had a Go node and a Rust node call each other.
122. **A peer's URL is checked by Go's rules, ported** (`peers`). Go parses it with `net/url` and refuses what
    that refuses. Here a URL must be `http` or `https`, without a user, a query, a fragment, a space or a
    control character, and its host is checked by a port of Go 1.27's `parseHost`: a `[` only at the start,
    only an IPv6 address in brackets (with a zone after `%25` if it has one), one colon at most outside them
    with digits or nothing after it, only the bytes Go takes in a host, and escapes only of bytes that are not
    ASCII and of `%`. A `%` in the path must begin an escape. What is left: the address in brackets is parsed
    by the standard library's parser where Go uses `netip.ParseAddr`, with no vector from Go between them;
    Go writes the URL back from its parts, which this does for the host only (its escapes are undone and it
    is written anew, so an escape in a zone of a byte that needs none goes), so a path that Go would write
    anew (one with bytes that are not ASCII) is kept as given; a space in a path and a lone `?` at the end are
    refused where Go takes them; and Go's `urlstrictcolons=0` setting has no counterpart.
123. **The router is Go's `ServeMux` for these four routes, written out** (`clienthttp`). `GET` serves `HEAD`; a
    route asked with another method is answered 405 with `Allow`; a path that is not clean is answered 307 to
    the clean one, as Go 1.27.0 does, and without Go's page, since the handler has named a type by then; the
    star (`GET *`) is refused with 400 and no words, and a caller of HTTP/1.1 is told that the connection
    ends; anything else is 404 in Go's words, before the token is looked
    at for a path that is none of the API's and after it for one that is. The query is read by Go's rules: a
    semicolon refuses it, a name given twice refuses it, `+` is a space. Go's five tests of the handler are
    ported; what Go's `ServeMux` does beyond them was written from its source and is compared by
    `gateway_compare` only (note 125).
124. **The gateway command is in the tools crate, and had no TLS in row 12.** `cmd/dostoevsky-gateway` is the binary
    `dostoevsky-gateway` of `dostoevsky-cli`, beside the server's and for the same reasons (note 117). Its
    flags, the order of its checks and the texts of what it refuses are Go's, `net.SplitHostPort`'s among
    them. In row 12 `-tls-cert` with `-tls-key` was refused with an error of its own, after the checks Go makes
    first, and the gateway served loopback only; row 15 gives the two flags their meaning (note 132). The token is the bytes of `DOSTOEVSKY_TOKEN` as they are. `-gen-token`
    takes 32 bytes from the system's `getentropy`. A host that is a name is bound at the first of its
    addresses that binds, and a port that is no port is refused in the standard library's words and not in
    Go's. Every request's context ends on an interrupt or a termination signal; the requests in flight then
    have five seconds, as with Go's `Shutdown`.
125. **The gateways are compared by `scripts/gateway_compare.py`** (`make gateway-compare`): the same bytes to
    each engine's gateway, every answer compared byte for byte but for the two headers that hold a time, and
    what the other engine then reads back from the directory. `make gateway-clients` runs the clients of the
    five languages against the Rust gateway with the script that runs them against Go's. Both need to listen
    on 127.0.0.1. The comparison has been run on Linux: 75 cases, none different. The clients have not been
    run against the Rust gateway.

## The sketches

126. **A duration and an instant are a count of nanoseconds** (`sketch`). Go's `time.Duration` is an `int64` of
    nanoseconds and `Observe` is given one that may be negative; `HotTopics` takes a `time.Time` and uses its
    `UnixNano`. The Rust sketches take an `i64` of nanoseconds for both, so that every value Go's can be given
    can be given here and nothing is converted on the way. Go's `Merge` refuses a nil sketch; there is none
    here. Go's `UnmarshalBinary` fills a sketch that exists; `HyperLogLog::from_bytes` makes one.
127. **The numbers are Go's but for their last bits.** A HyperLogLog's bytes are the same in both engines: the
    registers come from SHA-256 and from whole numbers. Its estimate below two and a half times its size is a
    logarithm, and a topic's score is a power of two with a fraction for an exponent. Go computes both with
    its own code, and on some processors joins a multiplication and an addition into one instruction, so Go's
    own answers differ in their last bits from processor to processor; Rust calls the system's library. The
    vectors hold these numbers with ten digits (`%.9e`), which is within five parts in ten thousand million of
    what Go computed, and the test takes a number that is within six such parts of what is written. A
    histogram's percentiles are whole numbers and are the same.

    **Those last bits can change which names a sketch of hot topics holds, not only their scores.** A name
    leaves a bucket when its score is the lowest by a strict comparison, and a name on probation enters by
    one. Where two scores are the same but for the last bit of a power, Go on one processor, Go on another and
    Rust may each put out a different one of the two. The vectors hold twelve such traces (`hottie`), and the
    test takes either of the two names there and nothing else. Go's `Exp2` is not ported: it would make Rust
    agree with Go on one processor only.
128. **The hot topics are keyed as Go's are, and so are compared in one bucket.** Go hashes a name with
    `maphash` under a seed made for each sketch; Rust uses the standard library's `RandomState`, a keyed
    SipHash with a key for each sketch. Which names share a bucket therefore differs between two sketches of
    one engine, and no vector can hold it. With one bucket the hash decides nothing but whether a name is the
    one a probation entry remembers: `sketch-go.txt` has 40 runs of events into one bucket, names that stay,
    names that are passed over and names that push another out, with time going back as well as on, and what
    `Top` then gives at three instants. With more buckets the Rust sketch is checked by Go's own tests of
    recall, ported. A further 52 rows (`hotk`) ask `Top` for fewer names than the bucket holds, so that one
    name puts another out of the ranking, with names of more than one byte, names at and over the bucket's
    limit in bytes, and four names with one score to the bit, which are ranked by their bytes. Twelve rows
    (`hllbad`) are bytes that are and are not a HyperLogLog, and one (`latfull`) is a histogram whose counter
    is full.

    **A topic's name is UTF-8 here** (`&str`), where Go takes any bytes as a `string`. A name that is not
    UTF-8 cannot be given to the Rust sketch at all. Lengths and the order of equal scores are by bytes in
    both, as the rows above check. The engine's own topic names are ASCII letters, digits, `_` and `-`.

## The Node addon

Row 14b. `dostoevsky-node` is a library Node loads; there is no Go binding to mirror, so the reference is the Go
engine through its conformance driver. `rust/crates/dostoevsky-node/README.md` has the interface.

- **No outside crate.** Node-API is a C interface whose functions do not change once added. The 22 the addon
  calls are declared in `src/napi.rs`, all of version 6 of the interface or older, and nothing is linked: the
  symbols are the Node process's, found when it loads the library. On macOS the linker is told so (`build.rs`,
  `-undefined dynamic_lookup`); on Linux a shared library may name symbols it does not hold. `napi` and
  `napi-derive`, expected in `DEPS.md`, were not added.
- **Every call runs on the JavaScript thread and returns when the engine has answered.** A publish returns once
  its record is durable, as `Node::publish` does. No call waits for a record that is not there: `read` is the
  engine's read without waiting.
- **A panic does not unwind into Node.** Each call runs under `catch_unwind`, and a panic is thrown to JavaScript
  as an error with the code `other`.
- **The library reads through an address only if it is one of its own open stores.** Node hands a store back as
  an address inside a value, and hands on such a value whoever made it, another addon in the process included.
  `src/stores.rs` lists the boxes `open` made and `release` has not freed; a call looks its address up there, under
  the list's lock, before it reads the box, and takes its own share of the store (`Arc::clone`) instead of a
  reference into it. An address that is not listed is refused with `other`, "a store was expected". Node-API's
  type tag (version 8) would say who made a value; the list needs nothing beyond version 6 and also says that the
  box is still there. Not tested, because it takes a second addon to make one: a value of another addon's making.
  Tested: every other kind of value in a store's place, and the list by itself.
- **A store the program forgot is closed by the collector** when it lets go of the store's value. A store is
  otherwise closed by `close`, and closing twice is no error, as in the engine.
- **Errors carry the driver's codes.** An engine error is thrown as an `Error` whose `code` is `Error::code()`,
  the name the conformance driver reports, and whose message is the engine's text.
- **The clock and the random source can be fixed only in a library built with the `test-seam` feature**
  (`fixInputs`, `advance`). Without it the two functions are not in the library at all.
- **How it is compared with Go.** `test/driver.js` is a conformance driver written over the JavaScript interface:
  it answers `open`, `close`, `publish`, `read`, `position`, `commit_batch`, `fix_inputs` and `advance` with the
  Go driver's bytes, writing JSON as Go's encoder does. `scripts/differential.py` runs it beside the Go driver and
  the Rust driver on `traces/binding-surface.json`, in both formats. `test/cross.test.js` has each engine open the
  other's store. `make node-binding-test` runs both and the tests of the interface itself.
- **A string with half of a surrogate pair is refused before the engine sees it.** JavaScript strings are
  UTF-16 and may hold one half of a pair alone; Node writes U+FFFD for it when it gives the string out as UTF-8, so
  two IDs that differ only in such a half would reach the engine as one ID and the second publish would be answered
  as a repeat of the first. `index.js` throws a `TypeError` for such a string in every argument that takes one, a
  value or a state given as a string included. The check is in `index.js`, not in the library: the native
  functions are not an interface, and called directly they still get Node's U+FFFD.
- **The npm package is a layout and a test, and is not published.** `package.json` in the crate's directory is
  marked private under a placeholder name. `scripts/node_package_staged.py` lays out `index.js`, `index.d.ts`, the
  README, the license and `prebuilds/<platform>-<arch>/dostoevsky.node` for each library it is given, and refuses
  a manifest with a dependency or with a script that runs at install or pack time. `index.js` finds the library by
  `DOSTOEVSKY_NODE_ADDON`, then beside itself, then under `prebuilds`; Linux without glibc is told apart by Node's
  report, which names the glibc it runs on. `make node-package-test` packs, installs the tarball with no network and
  runs the quickstart from the installed copy. Not done: a library for more than the system the test runs on in
  one tarball, a stated oldest glibc, a macOS library loaded by a test, and anything that touches a registry.
- **The WebAssembly module has a wrapper and a package layout, not published.** `dostoevsky-wasm/index.mjs` is a
  class over the plain exports that copies bytes in and answers out, imports nothing, and is tested on the same
  Go-written rows as the exports (`test/wrapper.test.mjs`, part of `make wasm-test`). `node.mjs` reads the module's
  file. `package.json` is private under a placeholder name; `scripts/wasm_package_staged.py` lays the package out
  and `make wasm-package-test` packs it, installs the tarball with no network and uses it by its name. Not done: a
  run in a browser, and anything that touches a registry.
- **What the tests found in both engines, and now state:** an ID given again with other content is refused with
  `conflict`, and a segmented store reads a record published without a value back as an empty one, where the
  legacy journal keeps the two apart. The Go driver answers the same in each case.
- **Not exposed:** reads that wait, batches, retention, backup, migration, verification, inspection, repair,
  upgrade, the workflow store, the server and the peers; offsets beyond 2^53 - 1 (an offset is a JavaScript
  number); asynchronous calls; Windows.
- **WebAssembly: plain exports, no generated glue.** `dostoevsky-wasm` builds the two crates without I/O for
  `wasm32-unknown-unknown` as one module that imports nothing. A caller passes bytes through room the module
  gives (`dost_alloc`, `dost_free`) and reads an answer from one result buffer. Exported: CRC-32C, base64, a
  frame written and read, and the wire codec's verdict on a header, a request and a reply, with an accepted frame
  encoded again. `wasm-bindgen`, expected in `DEPS.md`, was not added. `make wasm-test` replays the Go-written
  rows of `crc32c-go.txt`, `base64-go.txt`, `frame3-go.txt` (A and R) and `wire-go.txt` (H, Q and P) through the
  module in Node. The decoded fields of records, commits, checkpoints and wire frames are not exported one by
  one, and nothing that needs a file is in the module.

## TLS

129. **`rustls` is where Go's `crypto/tls` is** (`dostoevsky-server::tls`, which mirrors no Go file). The
    sessions are TLS 1.2 and 1.3, Go's `MinVersion: tls.VersionTLS12`, and no client certificate is asked for.
    `ring` does the arithmetic. What a client can see that differs from Go's server: for TLS 1.2 Go still
    offers suites with CBC and SHA-1, and this offers only the ECDHE suites with AES-GCM and ChaCha20; a key
    may be RSA of 2048 bits or more, P-256, P-384 or Ed25519, where Go also takes P-521 and shorter RSA; and
    how a session is resumed is each library's own. None of this has been compared with Go by a run.
130. **A session sits behind the connection type, in two forms.** `Sock` has a third kind, a TCP or unix
    connection with a session over it, and the wire server, the HTTP server and their deadlines are the same
    code with and without it. As Go's `tls.Server` does, accepting reads and writes nothing: the session is
    agreed by the first reads, within the deadline those reads have, which for the wire server is the time
    allowed from accept to WELCOME. **The HTTP server's connection has a thread,** which reads and writes
    with deadlines and waits; one thread reads while another writes: a lock is held for the whole of a read
    so that what arrives reaches the session in order, and another from the making of output to the end of
    its writing. What the session must send because of what it read, the server's half of the agreement or
    the answer to a change of keys, is sent by the reader, unless a writer is at work, which then sends it
    with its own next output. **The wire server's connection has none** (note 112) and its session never
    waits: a read gives what the session holds, after giving it what has arrived, or says that there is
    nothing now; a write gives the session bytes, and the session takes none while what it made before has
    not left, so it never holds more than it took at once (64 KiB, the library's limit). What the
    connection had no room for is kept and written when the loop finds room, the server's half of the
    agreement among it, so that nothing in a turn waits. A reply is written when the session's bytes for it
    have left, not when the session has taken it: until then it holds its place in the window and its time
    to be written runs, as Go's `Write` has not returned. A test writes a megabyte to a client that reads
    none of it yet, in both versions. The loop waits on the connection alone and never on the session: a
    turn reads until the session and the connection both have nothing, so nothing the session holds is left
    behind a wait.
    **The wire server agrees a session beside its loop** (`agree.rs`). The agreement is arithmetic, some
    0.6 ms of a processor for each new connection with a P-256 key, and in a turn of the loop every other
    connection waited for it. So a connection over TLS is booked when it is accepted, as before, and given
    to one thread, `dostoevsky-agree`, which waits for all the connections whose sessions are not agreed
    yet and for none alone, reads what came for each and has the session answer (`Secure::agree_now`). The
    loop is told of a connection when its session is agreed and meets it then for the first time; a HELLO
    that came with the last of the agreement is in the session and is read in that first turn. A session
    that fails, or is not agreed by the instant the client must have authenticated by, is closed, which
    tells the loop, and the loop lets it go: the server's books are the loop's and the acceptor's as before.
    A client that says nothing costs a place in that thread's wait until that instant, and no thread. The
    agreements are done one after another on that thread; a second thread, with the connections dealt
    between them by number, is what more than it can do in a second would need, and is not built. A test
    holds forty silent connections while two clients are served, and says which thread agreed.
    The HTTP server's watch on a caller asks the session what it holds (`Secure::pending`): bytes for the
    next read come first, so a caller that wrote its next request and then closed its side has not gone, and
    its closing counts once those bytes are read. One look reads the connection once at most, and is made
    outside the lock of the list of watches; a request is ended outside that lock too. The session is also
    asked at the moment a watch begins (`Secure::held`): the read that took the request may have taken the
    caller's closing with it, and then nothing more arrives on the connection to tell the watch, though the
    caller keeps the connection open for the answer. Such a request is ended at once; one whose session holds
    the next request is not watched.
131. **Closing.** Closing the writing side tells the other side that the session is closed, as Go's
    `CloseWrite` and `Close` do, and not at all while a write is under way; that write is ended by the
    closing of the connection, as in Go. The HTTP server allows the notice one second where Go allows five.
    **The wire server waits for nothing:** its notice is written if the connection has room for it at that
    moment, and otherwise not at all, where Go would wait up to five seconds for room; a connection without
    room for some thirty bytes has a client that is not reading. It is not written while a reply is under
    way, which here is from the first byte the session took of it until its last has left, nor before the
    session is agreed, as Go's `Close` sends none then. A server that is closing cuts each connection and
    writes nothing (`Sock::cut`), as Go's wire server closes the accepted connection and not the session.
    The HTTP server does the same to the connections it ends at a shutdown, where Go's closes their
    sessions. A connection that ends without its session being closed is an ended connection to the server,
    as it is without TLS. A caller that closes its session right after a reply reads either the server's
    closing or the end of the connection without it, and the server's TLS test takes either: with a thread
    for the writer that was seen on Linux in 3 of 11 runs, and on the loop it has not been counted. Tests of
    `tls.rs` show both ends in both forms.
132. **A certificate and a key are read as Go's `LoadX509KeyPair` reads them**: every certificate of the first
    file, the first of them the server's own, and the first key of the second, in PKCS#8, PKCS#1 or SEC1 form.
    Three refusals have Go's words: no certificate, no key, and a key that is not the certificate's. A file
    that cannot be opened is `open NAME:` and the system's reason, as Go writes it. Any other fault has the
    words of `rustls` after `tls: `, which are not Go's. The server command reads the pair where Go's does,
    before it opens the store; the gateway reads it after it has bound its address, as Go's does.
133. **The gateway over TLS speaks HTTP/1.1 only.** A client that names protocols is offered `http/1.1`; Go's
    `ServeTLS` offers `h2` first, and this server has no HTTP/2 (note 123). A client that names only `h2` gets
    no session. A request sent without TLS to a gateway with a certificate ends with the connection, after
    the alert `rustls` sends; Go answers it `400 Bad Request` with the text `Client sent an HTTP request to
    an HTTPS server.`
134. **What has no TLS still.** The mesh's HTTP client refuses an `https` address (note 121): a client needs
    the certificates it trusts, Go takes the system's, and which crate reads them here is not decided. The
    two comparison scripts have cases with a certificate: a P-256 key with any version, with TLS 1.3 and no
    other, with TLS 1.2 and no other, and an RSA key with TLS 1.2. The certificate is made with the `openssl`
    command as the contract's runner makes its own (the curve by its name, which Go requires) and trusted by
    Python's client, and the version each connection agreed on is compared and printed. They need a listener
    and ran in the row's receipts, four cases for the servers and four for the gateways, none different, with the
    contract's two TLS cases beside them. Go's client has not been run against the Rust server over TLS. The tests make a P-256 key and sign a certificate for it with `ring`, which is a
    dependency of the server crate's tests for that; no key is kept in the repository. Loading an RSA key is
    run by no test of the crate, only by that case of the scripts.
135. **Finding the segment of an offset reads no index but that segment's.** Go's `locate` searches the sealed
    segments by halves and asks each one's index for the partition's first offset, so it loads the indexes its
    search passes through. The cache holds 32 indexes and 8 MiB of ID tables; with more sealed segments than
    that, a read of an offset far from the one before loaded several indexes, each pushing another out (2.6 a
    read were counted over 44 sealed segments, and a read took 16 times as long as one in offset order). Here
    the log keeps the first offset of every partition for each sealed segment, apart from the cache and never
    pushed out of it: written when the segment is sealed, or the first time its index is loaded for any
    reason, and dropped when the segment is retired. `locate` searches those, and the one index a read needs
    is that of the segment it lands in. Nothing is read when the log is opened, so a segment that was sealed
    before costs one load the first time a search passes it, once. It costs sixteen bytes for a partition in a
    sealed segment (a partition's number and its first offset, with the padding between them), and the map's
    own entry for each segment: 704 bytes for 44 segments of one partition, 16 MB for a thousand segments of a
    thousand partitions. The answers and the errors are Go's. Two things differ beside the loads: the list of
    sealed IDs is no longer copied for every read, and with admission by frequency on, only the segment a read
    lands in counts as a use of its index, where Go counts every index its search asks. The size of the cache
    and what it pushes out are as in Go: a reader of scattered offsets over more segments than it holds still
    loads the index it lands in when that one is not there.

136. **The sealed segments' filters are read together at the first lookup of an ID.** After a start no filter
    is in memory, and the first publish with an ID looks through every sealed segment for it. Go reads each
    segment's filter file, and checks it against the segment, one after the other as it goes; then the time to
    the first publish grows with the number of sealed segments (a cold start over 128 of them was 6 to 9 times
    as long as over one, in Go and in Rust alike). Here the filters that are not in memory are read by eight
    threads before the lookup goes, the newest first and no more than the filter cache holds; the lookup itself
    is Go's, and a filter that cannot be read is read again by it and else the segment's index is used, as in
    Go. What is found, refused or written is the same; only the order of the reads differs.

## The Python binding

137. **There is no Go binding, so the reference is the Go engine.** `dostoevsky-py` is the node of
    `dostoevsky-core` as the Python module `dostoevsky_engine`, built on `pyo3` for Python's stable ABI: one file,
    `dostoevsky_engine.abi3.so`, for every CPython from 3.10 on. Its calls are in the crate's `README.md`. To compare it
    with Go, `rust/crates/dostoevsky-py/tests/driver.py` is the conformance driver written over the module: it
    reads the driver's request lines, makes each request through `import dostoevsky_engine`, and writes the reply as
    Go's `encoding/json` writes it (the order of a struct's members, a map's keys in order, base64 for bytes,
    Go's escapes for a string). The checks come in the Go driver's order. `scripts/python_binding_compare.py`
    (`make python-binding-test`, Linux) then compares the two drivers, in the legacy and in the segmented format:
    - `scripts/differential.py`, unchanged, on the stock traces `publish-read-commit` and `node-edges`, with the
      five `retain` requests of `node-edges` taken out for both engines, since the module has no retention.
      Every reply must be the same bytes but for the text of an error's message, and the trees the same bytes;
    - three rounds in which both write a store from the same requests, each then opens the store the other wrote,
      reads all of it, finds the committed positions and states and writes more, and each then opens its own
      again. After each round the replies and the two trees must be the same bytes.
138. **What the module exposes, and what it does not.** Exposed: `Open` and `OpenSegmented`, `Publish` with a key
    and an ID, `PublishBatch`, `Read` and `ReadBatch` without waiting, `Position`, `Commit`, `CommitBatch`,
    `VerifySegments`, `Truncated`, `Close`. **Not exposed:** retention (`Retain`); `Backup` and
    `MigrateSegmented`; `InspectJournal`, `RepairJournal` and `UpgradeJournal`; a read that waits, `WaitFor`,
    `AtEnd` and `OnChange`; `read_by_id`, which Go has not either; a deadline or a cancellation for a call (every
    call runs with Go's `context.Background()`); the size cap (`SetJournalCap`); the workflow store; the server, the peers and the
    gateway; the sketches. A value and a state must be `bytes`: a `bytearray` or a `memoryview` is refused.
139. **An error keeps its code.** The engine's `Error` becomes `dostoevsky_engine.Error`, whose `code` is
    `errors::Error::code`, the name the conformance driver reports, and whose text is the engine's message. The
    module has one exception class and no class for each code: a Go error can wrap several sentinels (note 8),
    and the code is the one answer both drivers give. An argument of the wrong type never reaches the engine:
    it is Python's `TypeError`, `ValueError` or `OverflowError`. A topic, a key, an ID or a group that is not
    valid Unicode (a lone surrogate) is refused there too; Go would be given its bytes.
140. **The interpreter is released around every call into the engine,** so other Python threads run while a
    publish waits for its sync, and publishes made from several threads share a write as they do in the engine. A
    value is copied once on its way in and a record's value once on its way out. `Node` and `Record` are frozen
    classes: the node's own locks are the only ones. A node that Python frees without `close` is closed then (a
    `Drop` that calls `close`): the journal or the segment log is let go of under the node's write lock, which
    closes the descriptor that holds the directory's lock, so an `open` of the same directory that follows
    succeeds at once. Without it the descriptor closed only when the engine's last `Arc` of the node went, and a
    thread finishing a group of publishes can hold one a moment longer. `close` syncs nothing and has nothing to
    sync: what was acknowledged is on disk. It runs with the interpreter held.
141. **The seam is a feature of the build.** Go's `internal/seam` cannot be reached from outside the module, and the
    Go driver reaches it for the tests. Here the cargo feature `seam` adds `dostoevsky_engine._seam` with `fix` and
    `restore`; it is off unless asked for, and `make python-binding-test` builds the module both ways, runs the
    Python tests against each, and compares with Go using the build that has it. The named points (`arm`,
    `disarm`) and `advance` are not exposed: the traces that kill or fail a process at a point are the Rust
    driver's.
142. **The module is built with the profile `addon`,** which the Node addon shares: the release profile
    without the strip of the finished library. Cargo strips a release build after it is linked, and on macOS 27.2 with Xcode's tools of
    that release the loader then refuses the library: `mis-aligned LINKEDIT string pool`. Measured on one
    machine: the library loaded from a debug build and from a release build with `strip = "none"`, and was
    refused from a release build as it stands, with `strip = "symbols"`, and without link-time optimization.
    The workspace's commands are release builds and are not touched: a command is not loaded by `dlopen`.

## Version 4 of the segment format

143. **A segment format that Go has not got: version 4, written to its full length, for a new store that asks for it.**
    In version 3, Go's, the active segment grows: a write appends to the file and syncs it, so each synced write
    also changes the file's size. In version 4 the active segment is made at its full length (zeros, and two mark
    blocks at its end), a write overwrites zeros in place, and the mark, which says how far the data reach, is
    moved and synced before the reply, always. Opening tells a zero tail from the remains of a torn write and from
    data that was reported and is gone. A roll cuts the old segment to its data. The next segment is made ahead by
    a thread of its own, and a roll that finds it not ready makes it itself. The log waits for that thread when it
    is closed or dropped and removes a file made ahead, and the thread removes only a file it made itself: nothing
    of a closed log writes in the directory once the store is given up. A version 4 store says so in a `FORMAT`
    file beside `RANGE`, and opening goes by that file; a store without it is version 3, as every store made before
    is, and stays version 3 whatever is asked. **Only a new store is version 4, and only when the process has
    `DOSTOEVSKY_SEGMENT_FORMAT=4`**; the default stays version 3 until the Go engine is no longer used. Go refuses a
    version 4 segment by its version number. The storage tool makes a version 3 store version 4 where it lies with
    `-mode migrate-format`, in steps that can each be done again, and takes back a migration that did not finish
    with `-mode undo-migrate-format`; a finished one cannot be taken back. A workflow store refuses version 4.

## Not yet known

- **What connections a server merely holds still cost, after the loop waits with `epoll` and `kqueue` (#174).** Job
  hld4 (11 Dec 2026; Linux aarch64; 15 interleaved rounds; its rule fixed before the run; Rust server of main
  `42252caf`; records of 512 bytes; no TLS; a unix socket; 500 and 980 connections held, greeted and silent) found
  **no cost at 32 producers** (the rate 0.991 and 1.002 of none held, the p99 1.066 and 0.989; the control, none
  held run again, inside its bounds). **At 1 producer it did not decide:** the control's p99 came out 1.102 of the
  first run, 0.002 outside its bound of 1.10, so the figures it would have judged (rate 0.989 and 1.010, p99 1.000
  and 1.028) are not taken as an answer. The run is not repeated for another one; the 1-producer point is measured
  again in the next run of the load measurements, under the same rule. The packet of hld4 is kept with the
  project's measurement records.
- **One row of `journal-entries-go.txt` was set by hand to Go 1.27.0's stated answer:** the time written with an
  escape (note 42). The rest of the file is what Go 1.24.7 wrote, and Go 1.27.0 writes the same for every other row.
- **How calls are grouped under load.** Both engines write one caller's records in its order and give every
  record one offset, and the tests check that for Rust. How many calls share a write depends on timing in both, and
  is not compared: the differential sends one request at a time.
- **Kills between the groups of one write.** Every named point of a write is killed at through the driver, for a
  start, for a poll that stages two transitions, and at a rollover. The traces compare each reply after the store
  is opened again and the files at the end of the trace, not the files as each kill left them; the conformance
  cases have each engine open what the other left.
- **How commands group under load in the store.** A test holds the owner inside one write and checks that the four
  commands that wait become one group. How many share a write otherwise depends on timing in both engines.
- **Seeds split over several frames are not compared with Go byte for byte.** A Rust test writes three groups with a
  mebibyte of state each, which go into three seed frames, and reads them back. A trace with such states would be
  several megabytes; the differential's retention traces have small states and one seed for each partition.
- **go1.27.0 is not on the machine that wrote this.** Every vector file's first line names go1.27.0, and the rows
  under it are that release's: a run of `regenerate.sh` under go1.27.0 on `main` `fbf9e87b` gave each file byte
  for byte, `workflowlog-go.txt` but for its first line, which named the Go 1.24.7 that had written its newest
  65 directories and now names go1.27.0. The tests here ran against Go 1.24.7's binaries.
- **A binding error's path for a key that is a number, or holds a dot,** is not shown by any row of
  `json-errors-go.txt`. Rust writes the key as it is.
- **Errors of the system outside the steps of note 104.** A read or a write of the journal or of a segment that
  fails, and an open of a sealed segment, an index or a filter, carry Go's reason without the operation and the
  path that Go's `os` package puts before it. No conformance case, vector or differential trace reaches one, and
  none was made to fail by injection.
- **Failures of system calls are compared only while a workflow store opens.** The 106 failures of note 104 and
  the failed close of `RANGE.tmp` were injected with `strace` on Linux, x86-64, against Go 1.24.7's driver. The
  same calls during a publish, a retention, a backup, a repair or a migration, and any failure of a system call
  on macOS, were not injected.
- **The claim of a receipts directory with the uutils `mkdir`.** The probe and the self-test ran with GNU
  coreutils 9.4 under bash 5.2, and with the `/bin/mkdir` of macOS 27.2.1 under bash 3.2.57 on APFS, each with the
  stand-in as well. They were not run with the uutils `mkdir`, which the Linux ARM64 host of the receipts has.
- **A failed close of a directory is not made to fail in a kept test.** The test of `goos` reports the close as
  failed after closing, and the reading of the sources keeps the standard library's listing out. The failure
  itself, `EIO` on the close of `store/segments`, is the gate's, injected with `strace` on Linux.
- **The texts of errors when a tree cannot be removed.** `goos::remove_all` names the first failure as Go's
  `RemoveAll` does, `unlinkat`, `openfdat` or `readdirnames` with the path. Nothing compares them with Go's,
  and no test makes any but the first of the three.
- **`goos` on Linux on x86-64.** The flags for entering a directory differ between Linux's architectures. The
  tests of `goos` ran on Linux ARM64 and on macOS ARM64, not on x86-64. That a directory entered this way is
  closed across an exec (`O_CLOEXEC`) is not tested anywhere.
- **`goos` on any other system** lists and removes through the standard library, and was not compiled.
- **Stopping and continuing the tool outside Linux.** `tests/signal_cleanup.rs` uses Linux's numbers for the two
  signals on Linux and the BSD numbers, which are macOS's, everywhere else. It was run on Linux only.
- **A signal to `dost-storage` while it works** is tested for Rust's tool (note 92) and was run by hand for Go's;
  the comparison of the tools does not send one.
- **Five rows were added by hand from Go 1.27.0's stated answers,** because that release is not on the machine that
  added them: the last row of `goquote-go.txt` (U+1FAE9) and the last four of `driver-requests-go.txt` (base64 text
  longer than the bytes a field holds). Their writers produce the same rows, last. Every other row of those files
  was written by Go 1.27.0 itself. The next run of `rust/testdata/regenerate.sh` under 1.27.0 confirms the five or
  shows a difference.
- **The lint gate on releases newer than the pinned one.** `sha256.rs` and `crc32c.rs` avoid `chunks_exact`, which
  newer lints object to; that could not be confirmed with a newer release.
- **Wire bytes of a server.** `scripts/server_compare.py` (`make server-compare`) sends both servers the same
  bytes and compares the replies, where a connection is closed, the exit status, and what the other engine's
  server reads back from the directory. It needs to bind unix sockets.
- **The server under load.** Measured three times on a Linux machine (ARM64) at `bdbc71d1`, with
  `scripts/server_load.py` as described below, Go beside Rust: the most threads 8 and 10 in every run; the
  most resident memory 63 to 67 MB and 25 to 28 MB; processor time over the 30 s in which the reads wait 0.12
  to 0.14 s and 0.10 to 0.15 s; at rest with the waits held 0.0% and 0.0% of one processor, no processor
  time in three seconds on either side. The ten threads are the seven of note 112, the command's own, the
  one that serves the listener and the one that waits for a signal. The first form of the server, a thread
  for each connection and each read, measured once at `1ef728ac` on a machine of two cores: 6148 threads,
  96 MB, 5.27 s of processor in the wait, 14.3% at rest. **What these runs do not say:** records a second
  have not been measured on either engine, nor what a publish costs while thousands of reads wait on its
  partition, nor the four threads under reads that go to the disk; the load's reads all wait on the offset
  after the last record of their own connection's topic. The Rust server's first look, before any
  connection, had 17 to 19 MB resident in these runs and 2.7 MB in a run at the row's first commit; why
  they differ was not looked for.
  `scripts/server_load.py` (`make server-load`) gives both servers 1024 connections and 4096 reads that wait at
  once, at the default limits, and reports the largest count of threads and the largest resident memory of each.
  It also reports the processor time each server uses while its reads wait and nothing happens, over a window
  at whose two ends every wait of the server is shown to be held: the load offers exactly as many waiting reads
  as the server has waits, and one more is refused with `limit` immediately before the window and immediately
  after it, with no answer to an offered read at either end. Then connections are closed with their reads
  waiting and nothing else is sent for a second, and the processor time of that is the cancellations'; the
  connections and reads that take their places are a part of their own with its own time, nothing in it is
  tried again, and one more read is refused after it. It needs to bind unix sockets.
- **The server's tests through a listener.** A sandbox that refuses every listener leaves three tests of the
  server crate, and those of the command that bind a socket, with nothing to say: they pass without testing.
  Each writes a line that begins `NOT RUN, no listener here:` and names the test, past the harness's capture.
  With `DOSTOEVSKY_LISTENERS_REQUIRED` set in the environment such a test fails instead.
- **Where the tests and the scripts make their directories.** The command's tests that bind a unix socket make
  a short directory in `/tmp`, or in the directory `DOSTOEVSKY_TEST_SHORT_DIR` names; `scripts/server_load.py`
  takes the same variable, and `rust/testdata/regenerate.sh` makes its directory under `TMPDIR`. A run whose
  sandbox denies `/tmp` names a short directory it may write to; the ancestry tests judge that directory's
  ancestors, so one below a directory others may write to, and that is not sticky, fails them for its own
  reason. The signal test of `dost-storage` sets the interrupt to its default itself: a run started in the
  background comes with it ignored.
- **Go's two fuzz targets of the server** are a test over their seeds and 200 inputs made from them, not fuzzing.
- **Why a read on macOS is sometimes not told of a shutdown at the other end of a unix socket pair.** Open.
  Up to 7 reads in 2,000 waited out a limit of two seconds; none in 12,000 on Linux; the close told each. The
  cause is not known, TCP has not been asked, and whether a read of the same socket can outlast its limit
  beside other tests on macOS has one unexplained sighting (the wire server's section, "The run that waited
  without end"). The tests count and do not accept: a count is a measurement, not a bound that was met.
- **The server on a system other than Linux and macOS:** not compiled (note 114).
- **Other platforms.** The first part of this row was run on one x86-64 Linux machine only. What changed after
  it was run on macOS, ARM64, under go1.27.0, and each set of receipts names its own machine and its Go.

## Before the cutover

What an operator must know before a deployment is switched from Go's server or gateway to these. Each is a
difference a caller or a certificate can meet, accepted by ruling, not an open question.

- **Check the certificate type of each real deployment before its switch.** A key may be RSA of 2048 bits or
  more, P-256, P-384 or Ed25519. Go also takes P-521 and RSA below 2048 bits; with either, this server does not
  start. Replace such a certificate first.
- **TLS 1.2 has only the ECDHE suites with AES-GCM and ChaCha20.** Go still offers suites with CBC. A client that
  has nothing else gets no session.
- **The gateway speaks HTTP/1.1 only.** A client that offers only `h2` gets no session; one that offers both gets
  `http/1.1`. Whether any caller of a live deployment negotiates `h2` today is being measured; if one does, HTTP/2
  must be served before that deployment is switched.
- **A request without TLS to a gateway with a certificate** ends with the connection. Go answers it `400 Bad
  Request`.
- **The closing message of a session is given one second,** where Go gives five.
- **The server agrees every TLS session on one thread of its own,** the signature with the certificate's key
  included, beside the loop that serves the connections. Go agrees each on the connection's own goroutine.
  Connections that only begin sessions, which need no token, therefore delay one another, most with an RSA key,
  and no longer the connections that are being served. The gateway gives each connection a thread and is as Go
  is.
