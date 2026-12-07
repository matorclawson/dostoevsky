# Workflow contract cases, version 1

Cases that every implementation of `dostoevsky-workflows` must pass. They drive an engine from outside, through a driver
program. Nothing in a case depends on the language the engine is written in.

The reference is the Go engine of `github.com/rodriveracom/ephemeral` v0.3.0, driven by `reference-go/`, a nested Go
module used only for testing. It leaves with the reference.

Run as: your normal user. Where: a Linux or macOS machine with Go 1.25+, a C compiler, the system SQLite library,
Make and Python 3.9+, in the repository root. sudo: no.

```sh
make contracts-workflows
```

This builds the reference twice, against the system SQLite library and against the embedded pure-Go SQLite, and runs
every case for each ordered pair of the two. Another implementation joins with one more `--engine NAME=PATH`.

- `--pair FIRST:SECOND` runs only that order.
- `--sqlite NAME` says an engine keeps the Go engine's SQLite file. `db` steps and the schema comparison apply only
  while such an engine has the store open; the summary counts the `db` steps left out. A `switch` between an engine that
  keeps the file and one that does not fails: moving a store between them is a migration.
- `--migrator PATH` runs migrations. Without it a case that needs one prints `NOT COVERED`.
- `--migrator-lacks FEATURE` declares what the migrator cannot do: `leased_migrate` (it moves a store while a run is
  leased and carries the lease over) or `refuses_leased` (it refuses with `busy` while a run is leased). A migrate step
  marked `"leased": true` shows the first when it succeeds and the second when it carries `"error": "busy"`; the case's
  `needs` lists it. The stand-in moves leases, so `make contracts-workflows` declares that it lacks `refuses_leased`
  (`migrate-busy-leased` prints `NOT COVERED` by name and fails if that flag is left out: the stand-in is its
  fail-before). A migrator that refuses while a run is leased lacks `leased_migrate`: `migrate` and `migrate-publish`
  carry a lease over, which it must not, and print `NOT COVERED` for it. The stand-in reports `leased_runs`, and the
  runner checks every `"leased"` mark against it.
- `--lacks NAME=FEATURE` declares that an engine lacks `start_once_at` or `migrate`. The cases that need it print
  `NOT COVERED` and are counted apart, never as passes.

The public reference lacks `start_once_at`: `StartOnceAt` is in use but in no published version of the Go module, so
`start-once-at` and `migrate-start-at` print `NOT COVERED`. Nothing in this repository runs them: they run only against
source that has the call, built with the `startonceat` tag.

## Driver protocol

One JSON object per line in, one per line out, until end of input; the driver then exits with status 0. The runner sends
`{"op": "open", "db": PATH}` first. Replies are `{"ok": true, "result": ...}` or
`{"ok": false, "error": CODE, "message": TEXT}`. Only the code is compared, never the text.

`input`, `value`, `failure` and history `data` are base64 on the wire, in the standard alphabet with padding. A case file
writes them as text, or as `{"base64": ...}` for bytes that are not UTF-8. A driver's standard error is free text and is
not compared. A driver answers each request once. An unknown op gets an error reply; the reference driver may instead
end on a request it cannot read, which fails the case.

| op | fields | result |
|---|---|---|
| `open` | `db` | |
| `close` | | |
| `register` | `name`, `version`, `steps`: `kind`, `name`, `attempts`, `backoff_ms`, `retry_delays_ms`, `millis`, `label`, `next`, `field`, `cases`, `default`, `children` (`name`, `version`, `queue`) | |
| `start` | `run`, `name`, `version`, `queue`, `input`, `attrs` | |
| `start_once` | as `start` | `created` |
| `start_once_at` | as `start`, and `at_ms`, the Unix time in milliseconds at which the first activity becomes due; left out, there is no instant | `created` |
| `poll` | `queue`, `lease_ms` | `task`: null, or `run`, `activity`, `token`, `step`, `attempt`, `input` |
| `finish` | `run`, `token`, `value`, `failure` | |
| `fail_permanent` | `run`, `token`, `failure` | |
| `heartbeat` | `run`, `token`, `lease_ms` | |
| `signal` | `run`, `key`, `name`, `value` | |
| `cancel` | `run` | |
| `attributes` | `run`, `attrs` | |
| `describe` | `run` | `id`, `name`, `queue`, `state`, `version`, `step`, `attempt`, `due` (string, ms), `value`, `attrs` |
| `history` | `run`, `after`, `limit` | `events`: `sequence`, `time` (string, ms), `kind`, `step`, `data` |
| `list` | `state`, `after_id`, `limit` | `runs` |
| `find` | `key`, `equal`, `state`, `after_id`, `limit` | `runs` |
| `next_due` | `queue` | `due`: null, or a string, ms |

| code | meaning |
|---|---|
| `invalid` | a request or definition the engine refuses to accept |
| `missing` | no such run |
| `exists` | `start` with a run ID already used |
| `unknown_definition` | a run or child names a definition that is not registered |
| `version_conflict` | the name and version are registered with other steps |
| `start_conflict` | `start_once` for an ID bound to another request, or started without a record |
| `stale` | the lease token is not the current, unexpired one |
| `signal_conflict` | a signal ID reused with another name or payload |
| `run_closed` | a new signal for a finished run |
| `not_open` | no store is open |
| `busy` | a migration while the source is open |
| `fenced` | the store was migrated away: it refuses to open, or to take new work |
| `other` | anything else |

## Case files

`cases/*.json` hold `about`, `steps` and, when the steps use `migrate` or `start_once_at`, `needs` naming them. A step is a driver request (`do` is the op) with optionally `error`, `expect`
and `save`, or an action of the runner:

| action | meaning |
|---|---|
| `switch` | close the driver and open the store with the other engine of the pair. Compared before and after: the SQLite schema, every run's description and history, and the `list`, `find` and `next_due` results for each state, attribute and queue those runs have |
| `kill` | kill the driver and start it again; the same reads must be the same |
| `sleep` | wait `ms` milliseconds; the engine reads the system clock |
| `db` | run `query` on the SQLite file, read-only; the rows must equal `rows` exactly |
| `migrate` | move the store, `direction` `forward` (SQLite file into the other engine's store) or `back`; see below |
| `delay` | the latest `kind` event of `run` set a due time `ms` after its own time, within 250 ms (`late` widens the upper side); with `current` the run still waits for that due time |

After its last step every case's final state, everything `describe` and `history` show of every run, must equal the one
recorded from the reference in `golden/`, in keys, values and value types. Times and clock-made due times read `T`.
Child runs read `child#N`, in the order their parents list them, only where the engine writes their IDs: a run's own
ID, `ChildrenStarted`, and the `WorkflowFailed` reason `child ID failed` or `cancelled` on a step at which that run
started that child. Inputs, results, signals, failure texts, attributes and the value a failed run keeps are compared
as they are. This holds one engine alone to every field and byte, not only to what the steps expect.
`--record` writes these files from one engine (`--pair`); they change only with a case, and the commit says why. The
two `start_once_at` records were taken from the private source named above.

`expect` must be contained in the result: objects may hold more keys, lists must have the same length, and values must
have the same type. `"<nonzero>"` stands for any string that is not empty or `0`. `save` names a value from a result,
and `"$name"` uses it later, anywhere but inside
`steps`, whose labels such as `$end` are sent as written. Before comparing, only values the engine itself makes random
or time-dependent are replaced: the due time in the data of `ActivityScheduled`, `SignalWaitStarted` and `TimerStarted`
becomes `"due":T`, and child run IDs (as a run ID, in `ChildrenStarted`, and in the join's `WorkflowFailed` reason
`child ID failed` or `cancelled` on a step that started that child) become `child#1`, `child#2` and so on in the order a case first sees them. Inputs, results, signals,
failures and database rows are compared as they are. The runner refuses a case with an unknown action or key, and fails when
nothing ran.

## Migration

A migrator is a program that reads one request, `{"op": "migrate", "direction": ..., "from": PATH, "to": PATH}`, writes
one reply and exits. `to` is in a new empty directory, and a store keeps all its files in the directory of its path. The
result is `records`: one `[table, SHA-256]` for every record of the SQLite file's tables, sorted, whichever side holds
them. The hash covers the table name and then each column in table order: a storage class letter (`t`, `i`, `r`, `b` or
`n`), the length as 8 bytes, big endian, and the bytes (integers in decimal, NULL empty). An implementation computes it
from what its own store holds.

For a `migrate` step the runner closes the engine, runs the migrator, and checks:

- going forward, the report equals what the runner computed from the source file; arriving in a SQLite file, it equals
  what the runner computes from that file;
- the store left behind takes no new work and the new one takes it all, each tried on a copy: a lease from every queue
  the case started a run on, a new definition, and a new run of every definition the case registered. A refusal counts
  only as `fenced`, from `open` or from the request; anything else, a missing reply included, fails because it shows
  nothing. A path with nothing at it takes no work. The stand-in fences a SQLite file with triggers that raise
  `the store was migrated away`, which the reference driver reports as `fenced`;
- the public reads, as for `switch`, are the same from the new store.

With `"open": true` and `"error": "busy"` the migrator runs while the engine still has the source open: it must refuse,
change nothing and leave no store that takes work at `to`. With `stop` (`copying`, `before_handover`,
`after_handover`) the request carries that word; on reaching that point the migrator writes the one line
`{"stopped": POINT}` and dies with a non-zero status. A migrator that dies without saying so fails. Which point was
reached is the migrator's own word: from outside, the runner sees only that something was written at the target
directory before `copying` and `before_handover`, and what each store takes afterwards; it cannot tell those two stops
apart. After the crash:

| stop | the source | the target |
|---|---|---|
| `copying` | takes all work, as before | takes none |
| `before_handover` | either, never together with the target | takes none |
| `after_handover` | takes none | takes all work |

The same request without `stop` must then complete the migration. A refused or completed migration into or out of a
SQLite file is also compared record by record with that file, and a file that arrives must have the schema a new one
has.

`stand_in_migrator.py` moves one SQLite file into another. It checks the cases and the runner against the reference; it
is not the migration into the Dostoevsky log, which does not exist yet. When going forward into another kind of store,
the runner cannot read the target itself: the report, the public reads and the way back are the evidence. How long a
migration takes is not covered here.

## What an implementation on the SQLite file must reproduce byte for byte

An engine on another store must give the same bytes through the driver; the points about the file do not apply to it.

- The SQLite schema (`cases/schema.json`) and write-ahead-log journal mode.
- Every string and byte field stored with SQLite's TEXT storage class, including bytes that are not UTF-8.
- JSON the engine writes: compact; in strings `"` and `\` escaped, `\b`, `\f`, `\n`, `\r`, `\t` in short form, other
  control characters, `<`, `>`, `&`, U+2028 and U+2029 as `\u` with four lowercase hex digits, and everything else
  (including `/`, DEL and other non-ASCII) as it is.
- A definition's `spec` column: keys in the order `retry_delays_ms`, `label`, `next`, `field`, `cases`, `default`,
  `children`, `kind`, `name`, `millis`, `attempts`, `backoff_ms`, empty ones other than `kind` left out; the keys of
  `cases` in byte order; each child as `name`, `version`, `queue`, an empty queue left out.
- The start fingerprint in `start_requests.digest`: SHA-256, in hex, over these fields, each preceded by its length as
  8 bytes, big endian: name, version in decimal, queue, input bytes, number of attributes in decimal, then each
  attribute's key and value, keys in byte order. For `start_once_at` the column holds `at/`, the instant in decimal
  milliseconds, `/` and that fingerprint.
- Inputs, results, signal values and failure texts as the bytes given.
- Event data the engine builds has its object keys in byte order (`due`, `name`; `id`, `name`, `value`; attributes).
  Caller JSON placed inside it (a received signal's `value`, the results of a `parallel` join) is only compacted, with
  `<`, `>`, `&`, U+2028 and U+2029 escaped: its key order, repeated keys, number text and existing escapes stay. The
  joined result of a single `child` is the child's bytes unchanged.
- Child run IDs: `child-` and 32 lowercase hex digits.

## Not covered

Power loss, a failing write or sync, a migration's duration, the `synchronous` setting,
concurrent drivers on one store, a kill in the middle of a call, clock changes, and the command-line protocol of
`cmd/ephemeral`.
