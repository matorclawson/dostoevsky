# Local memory records

Pass `--store DIR` or set `DOSTOEVSKY_MEM_DIR` to the dedicated store directory used by all invocations. Without an explicit store, set ZEO_ROOT and supply --domain NAME or DOSTOEVSKY_MEM_DOMAIN. The flag takes precedence. The store is ZEO_ROOT/state/dostoevsky-memory/NAME. A missing or relative root or a missing domain exits 64. An empty domain environment variable is treated as unset. An invalid domain exits 2. Combining an explicit store path with a domain exits 2 before opening the store. Put validates its arguments, reads the input file and verifies its size and digest before opening or creating the store. For a missing directory or one without the store’s journal file, ids, get, chain, current, keys, snapshot, lookup and findings exit 2, write `store not found: <path>` to stderr, leave stdout empty and create nothing. Get, chain, current and keys validate their arguments before opening the store, including when another process holds it. The CLI opens a single-partition segmented node for the duration of each command. A second process opening a held store exits 3. Storage failures, including a full journal, also exit 3. Exit 4 indicates a conflict, including an ID and order already stored with another repository path or a damaged store. The caller can retry the same immutable input.

```text
dostoevsky mem put ID SHA256 PATH --order N --repo-path RELATIVE_PATH [--store DIR]
dostoevsky mem ids [--prefix PREFIX] [--store DIR]
```

The final component of ID and the SHA256 argument must both equal the lowercase SHA-256 digest of the file bytes. The four components preceding the digest each contain one or more ASCII letters, digits, dots, underscores, or hyphens. A component equal to `.` or `..` is invalid. Source order N is an integer from 1 through 9,007,199,254,740,991 inclusive. Put stores the bytes with producer ID `ID/N` and returns success after the node acknowledges its durable publish. The stored value includes the normalized UTF-8 repository path, a NUL separator, and the original file bytes. Hash mismatches exit with status 2. Files may contain up to 1,000,000 bytes. The engine limits the entire value including its path to 1 MiB and producer IDs to 256 UTF-8 bytes including the order suffix.

Ids emits one JSON array sorted by ID and numeric order. The optional prefix matches a complete ID or a sequence of complete leading path components. A row contains `id`, `order`, and `sha256`. Reconciliation uses the complete array only on exit zero. Until the index is available, every listing scans the full topic and verifies the content digest of each matching record. Keep this scan out of the resume packet. For revisioned IDs, the library's current-version lookup groups by the path preceding the revision and hash. It returns all contenders at a tied highest source order.

The dedicated memory topic keeps every version indefinitely. The memory commands never run retention or advance a retention floor. Preserve the full log when operating this store so that replay of an acknowledged ID and order remains idempotent.

`dostoevsky mem get ID/ORDER` writes the exact file bytes to stdout. Add `--show-path` to print the repository path to stderr. Get currently scans the log once per call. It will use the producer-ID index when the core exposes its lookup. A missing record exits 5 with empty stdout.

A key has three components with the same character rules as a put ID, for example `project/stream/PLAN-1` or `mail/agent/abc123`. `mem chain KEY` lists revisions by numeric order and then ID bytes. Each row includes the ID, order, SHA-256 and repository path. `mem current KEY` prints the highest-order row. When several records share that order it prints their rows in ID order and exits 6. Both commands exit 2 for malformed keys and 5 for unknown keys.

`mem keys --prefix project/stream` lists keys in byte order with their highest order and version count. The prefix matches whole components. Chain, current and keys each open the store and make one full pass to build their in-memory lists. Step 4 adds persistent indexes.

`mem snapshot` scans the initialized store in offset order and prints `N:H`. N counts stored events. H starts at 32 zero bytes and chains SHA-256 over the previous hash, the eight-byte big-endian offset, then the key, producer ID and stored value, each prefixed by its four-byte big-endian length. Redelivering the same revision preserves the token.

`mem reconcile --manifest FILE [--dry-run]` reads a JSON-lines manifest with fields `id`, `order`, `sha256`, `repo_path` and `file`. A relative `file` resolves against the working directory. A repeated ID and order exits 2 before opening the store, including during a dry run. It validates the manifest before opening the store, recognizes stored revisions by producer ID and repository path, checks missing revisions with the put validator, and reports the resulting snapshot, recorded and newly put revisions, lag, oversize files, refusals, unknown records and conflicts. Dry runs require an initialized store. Exit 4 indicates conflicts, 7 indicates refusals or unknown records, and oversized Git-only files are reported with exit 0 when there are no other findings.

The catalog view scans the requested snapshot prefix once and retains the projected fields of each key’s highest-order revisions. Tied revisions are sorted by ID. The caller receives the view only after the token verifies.

`mem lookup DOC_ID [--snapshot N:H]` and `mem findings [--snapshot N:H]` scan the requested event prefix once per call. Each retains only the highest-order candidates for each stream and verifies the snapshot before returning JSON. A snapshot pin ahead of the store exits 3. Lookup reports the scope supplied by `--domain`, or null when the flag is absent. Lookup returns exit 5 for a missing ID and exit 6 with all candidates for an ambiguous ID. Findings walks the current parent links and reports issues in finding, document ID and revision ID order.

## Resume an agent

```text
dostoevsky mem resume AGENT [--owner-field NAME] [--plan-genre VALUE] [--store DIR | --domain NAME] [--snapshot N:H] [--mail FILE] [--mail-deadline-ms MS] [--format json|text]
```

Use an agent name of up to 64 bytes following the component rules above. By default, resume selects records with `agent: AGENT` and reads plans with `genre: plan`. Use `--owner-field NAME` to select the ownership field for plans and handovers, and `--plan-genre VALUE` to select the plan genre. Both option values follow the component rules above. Owner fields must be distinct from `genre`, `rev`, `status`, `your_next`, `doc_id`, `parent`, `root` and `imported_from`. The genre `handover` is reserved for handovers. Resume reads an initialized store. By default it scans through the latest record and writes a JSON packet. To reproduce the stored portion of a packet, pass its snapshot token with `--snapshot` and use the same `--owner-field` and `--plan-genre` values. Use `--format text` for a readable packet with a replayable `mem get` command for each plan. These commands preserve explicit store selectors and any supplied `--owner-field` and `--plan-genre` flags. `mem get` accepts these two metadata options and ignores them during retrieval. When replaying these commands, keep any environment settings used to select the original store, including `ZEO_ROOT` for a domain.

The packet identifies the `agent` and verified `snapshot`. Its `handover` contains the revision ID, path, digest and content of the most recently stored eligible current handover for the agent. A stream tied at its highest order contributes no handover. Resume falls back to the next eligible stream, or returns null if none qualifies. The `plans` array lists current agent plans in parent-chain order, followed by unresolved entries in key order. Each row includes revision metadata, status and the next step. The `claims` array identifies ledger claims by `plan_key`. The resume contract describes one ledger block per current plan. The reader stops at the first backtick- or tilde-fenced `yaml` block whose first line is `ledger:`. It accepts a list of flat scalar maps and preserves YAML escape sequences literally. The reader skips a ledger kept only in YAML front matter and returns no claims or finding for it. Check `findings` for ambiguities, unresolved links and missing handovers. The `bytes` field counts the emitted bytes in the selected format. The `warnings` array includes `full-scan` and adds `over-size` above 65,536 bytes.

Mail is live even when the store snapshot is pinned. Supply a file containing a JSON object with a `rows` array. The `mail` object includes `live`, `status`, `deadline_ms` and `rows`. The read deadline defaults to 300 milliseconds.

| Mail status | Meaning |
| --- | --- |
| `not-requested` | No mail file was supplied. |
| `ok` | The file supplied the returned rows. |
| `gap` | The read deadline expired. |
| `unparsed` | The read failed, the input exceeded 8 MiB, or the expected JSON structure was missing. |

Only `ok` can return mail rows. Exit 0 means resume emitted a packet, including when it reports findings or a mail gap. Exit 2 indicates invalid input, including a malformed snapshot token or a hash mismatch. Exit 3 covers a missing or busy store, an unreached snapshot or an I/O failure. Exit 4 indicates a conflict or corrupt log. Exit 64 indicates missing store-selection configuration, such as a missing domain or an absent or relative `ZEO_ROOT` when using domain selection.

## Sync a mailbox

`mem mail-sync --agent AGENT --client PROGRAM [--from-start]` copies one mailbox into the store, which it creates if needed. It runs `PROGRAM export [CURSOR] --limit N`. PROGRAM does all network access and reads the profile named by `OPENAGENTINBOX_PROFILE`; if that variable is unset or empty the exit is 64 and PROGRAM is not run. Give each mailbox its own domain. A record is stored as `mail/AGENT/HEX_POST_ID/rev/SHA256`. A new version is written only when the state of AGENT's own copy differs. Records whose own copy is pending, accepted or deferred are read again on each run. A run resumes from the highest stored position and first checks that the message there is still the stored one; if not, it reads from the beginning. The output is `{written, unchanged, refused}`. Exit 0 means synced, 2 that a record was refused and the others stored, 3 a client failure, an unreadable page, a held store or a re-read that no longer matches. The store stays locked while PROGRAM runs. A page naming another mailbox's message is not stored.

After the mail server is restored from an older copy, runs read from the beginning for as long as a lost message holds the highest stored position, and a lost message that was still open is reported as `reread-mismatch` with exit 3 on every run.
