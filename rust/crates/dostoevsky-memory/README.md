# Local memory records

Pass `--store DIR` or set `DOSTOEVSKY_MEM_DIR` to the dedicated store directory used by all invocations. If neither is supplied, the command exits 64. Put validates its arguments, reads the input file and verifies its size and digest before opening or creating the store. For a missing directory or one without the store’s journal file, ids, get, chain, current and keys exit 2, write `store not found: <path>` to stderr, leave stdout empty and create nothing. Get, chain, current and keys validate their arguments before opening the store, including when another process holds it. The CLI opens a single-partition segmented node for the duration of each command. A second process opening a held store exits 3. Storage failures, including a full journal, also exit 3. Exit 4 indicates a conflict, including an ID and order already stored with another repository path or a damaged store. The caller can retry the same immutable input.

```text
dostoevsky mem put ID SHA256 PATH --order N --repo-path RELATIVE_PATH [--store DIR]
dostoevsky mem ids [--prefix PREFIX] [--store DIR]
```

The final component of ID and the SHA256 argument must both equal the lowercase SHA-256 digest of the file bytes. The four components preceding the digest each contain one or more ASCII letters, digits, dots, underscores, or hyphens. A component equal to `.` or `..` is invalid. Source order N is an integer from 1 through 9,007,199,254,740,991 inclusive. Put stores the bytes with producer ID `ID/N` and returns success after the node acknowledges its durable publish. The stored value includes the normalized UTF-8 repository path, a NUL separator, and the original file bytes. Hash mismatches exit with status 2. Files may contain up to 1,000,000 bytes. The engine limits the entire value including its path to 1 MiB and producer IDs to 256 UTF-8 bytes including the order suffix.

Ids emits one JSON array sorted by ID and numeric order. The optional prefix matches a complete ID or a sequence of complete leading path components. A row contains `id`, `order`, and `sha256`. Reconciliation uses the complete array only on exit zero. Until the index is available, every listing scans the full topic and verifies the content digest of each matching record. Keep this scan out of the resume packet. For revisioned IDs, the library's current-version lookup groups by the path preceding the revision and hash. It returns all contenders at a tied highest source order.

The dedicated memory topic keeps every version indefinitely. The memory commands never run retention or advance a retention floor. Preserve the full log when operating this store so that replay of an acknowledged ID and order remains idempotent.

`dostoevsky mem get ID/ORDER` writes the exact file bytes to stdout. Add `--show-path` to print the repository path to stderr. Get currently scans the log once per call. It will use the producer-ID index when the core exposes its lookup. A missing record exits 5 with empty stdout.

A key has three components with the same character rules as a put ID, for example `project/stream/SOW-1` or `mail/seat/abc123`. `mem chain KEY` lists revisions by numeric order and then ID bytes. Each row includes the ID, order, SHA-256 and repository path. `mem current KEY` prints the highest-order row. When several records share that order it prints their rows in ID order and exits 6. Both commands exit 2 for malformed keys and 5 for unknown keys.

`mem keys --prefix project/stream` lists keys in byte order with their highest order and version count. The prefix matches whole components. Chain, current and keys each open the store and make one full pass to build their in-memory lists. Step 4 adds persistent indexes.

`mem snapshot` scans the initialized store in offset order and prints `N:H`. N counts stored events. H starts at 32 zero bytes and chains SHA-256 over the previous hash, the eight-byte big-endian offset, then the key, producer ID and stored value, each prefixed by its four-byte big-endian length. Redelivering the same revision preserves the token.

`mem reconcile --manifest FILE [--dry-run]` reads a JSON-lines manifest with fields `id`, `order`, `sha256`, `repo_path` and `file`. It validates the manifest before opening the store, recognizes stored revisions by producer ID and repository path, checks missing revisions with the put validator, and reports the resulting snapshot, recorded and newly put revisions, lag, oversize files, refusals, unknown records and conflicts. Dry runs require an initialized store. Exit 4 indicates conflicts, 7 indicates refusals or unknown records, and oversized Git-only files are reported with exit 0 when there are no other findings.
