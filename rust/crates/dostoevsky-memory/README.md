# Local memory records

Pass `--store DIR` or set `DOSTOEVSKY_MEM_DIR` to the dedicated store directory used by all invocations. If neither is supplied, the command exits 64. The CLI opens a single-partition segmented node for the duration of each command. A busy directory or storage failure produces a nonzero exit. The caller can retry the same immutable input.

```text
dostoevsky mem put ID SHA256 PATH --order N --repo-path RELATIVE_PATH [--store DIR]
dostoevsky mem ids [--prefix PREFIX] [--store DIR]
dostoevsky mem get ID [--store DIR]
dostoevsky mem chain PREFIX [--store DIR]
```

The final component of ID and the SHA256 argument must both equal the lowercase SHA-256 digest of the file bytes. The four components preceding the digest each contain one or more ASCII letters, digits, dots, underscores, or hyphens. A component equal to `.` or `..` is invalid. Source order N is an integer from 1 through 9,007,199,254,740,991 inclusive. Put stores the bytes with producer ID `ID/N` and returns success after the node acknowledges its durable publish. The stored value includes the normalized UTF-8 repository path, a NUL separator, and the original file bytes. Hash mismatches exit with status 2. Files may contain up to 1,000,000 bytes. The engine limits the entire value including its path to 1 MiB and producer IDs to 256 UTF-8 bytes including the order suffix.

Ids emits one JSON array sorted by ID and numeric order. The optional prefix matches a complete ID or a sequence of complete leading path components. A row contains `id`, `order`, and `sha256`. Reconciliation uses the complete array only on exit zero. Listings currently scan the topic. For revisioned IDs, the library's current-version lookup groups by the path preceding the revision and hash. It returns all contenders at a tied highest source order.

Get writes the original file bytes to stdout for a complete digest-qualified ID. An absent ID exits with status 3. Chain accepts a component-bounded prefix such as a stream or SOW key and emits the same JSON fields as ids. It groups by SOW key, then sorts by numeric source order and ID. Every version at a tied order appears. Both read commands currently scan the topic.

The dedicated memory topic keeps every version indefinitely. The memory commands never run retention or advance a retention floor. Preserve the full log when operating this store so that replay of an acknowledged ID and order remains idempotent.
