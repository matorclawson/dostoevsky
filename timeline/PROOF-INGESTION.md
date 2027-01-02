# Timeline proof ingestion: shared rules for the Python and Rust writers

Status: DRAFT for review. Nothing here is released. It answers correction 1 of the External
Council verdict of 2027-01-02: no schema-only fix, and no proof is dropped silently.

Writers: `pack.py` (Python) and `crates/writer/src/timeline.rs` (`dost-seal pack`, native).
"Today" means this branch. "Rule" is what both writers must do. Where they differ, the rule is
a proposal until review accepts it.

## 1. Inputs

| Input | Form |
| --- | --- |
| embedded | `proof_packets` in the `const DATA = ` object of a timeline HTML file |
| raw | `proof_packets` in a JSON file that starts with `{` |
| external | one packet per `--proof FILE` |
| Python extra | proof records in `--extra` JSONL; explicit schema required |

Order is embedded or raw first, in array order, then external, in argument order, then Python
extra records in file and line order. The native writer does not support `--extra`. Order matters
for ties (section 5). If `proof_packets` is present it must be an array; explicit `null`,
objects and scalars are rejected rather than treated as an empty list. Each array entry must
be a packet object; malformed entries are rejected with `proof.schema`.

Rule: integer literals within -2^63..2^64-1 are retained exactly. Finite decimal and exponent
literals use IEEE-754 binary64 rounding; their decimal spelling and exact decimal value need not
be preserved. Integers outside those bounds, overflowing floats, non-zero values that underflow
to zero, `NaN` and `Infinity` are refused. Both writers enforce these bounds today. The pinned native JSON parser uses `float_roundtrip`;
Node archive round-trip controls cover selected halfway values and binary64 boundaries;
`float-parity.py` checks 14 selected and 64 deterministically sampled decimal literals against
Python binary64 parsing for each writer.

## 2. `zeo.proof-packet/v1` and legacy packets

A packet must have:

| Field | Rule |
| --- | --- |
| `schema` | exactly `zeo.proof-packet/v1` |
| `project` | string; the part before the first `/` is a valid lane name (section 3) |
| `task_id` | string, not blank |
| `staged_at` | a time (section 4), or derivable from `artifacts` |

Unknown fields are kept as given. Both writers reject duplicate JSON object keys in their
input documents, including nested objects and escaped spellings of the same key, so parsing
cannot silently overwrite a field. Duplicate-key errors report `input.duplicate-key` and the input source, without identifying
the key or field.

A **legacy packet** has no `schema` key. It is accepted only when embedded in HTML, and only if
`project`, `task_id` and `status` are all non-blank strings. The writer then adds
`schema: "zeo.proof-packet/v1"` and `schema_inferred: true`. A raw or external packet without
`schema` is refused. A `schema` key that is present with any other value, including `null`, is
refused everywhere.

Both writers do this today. `status` is required of legacy packets only.

## 3. Project and lane

Rule: lane = `project` up to the first `/`, with no trimming or case change. It must not be
blank, must be at most 256 UTF-8 bytes and must hold no control character. If no lane has that
slug, the writer adds one (`group: "Evidence"`, no commits or sessions) and says so on stderr.
Both writers do this today for proofs. This removes the `unbound proof` failure.

Difference outside proofs: for a **decision card** whose project has no lane and that no lane
lists, `pack.py` adds an Evidence lane and `dost-seal` fails with `unbound decision`. Open: pick
one. Proposal: add the lane in both, so one writer cannot publish what the other refuses.

## 4. Time

Rule: `YYYY-MM-DDTHH:MM`, optionally followed by seconds (`:SS`) and an optional
fraction of seconds introduced by `.` or `,`, then `Z` or `+HH:MM` / `-HH:MM`. A fraction
requires seconds and at least one digit. Use upper-case `T` and `Z`, years 0001–9999, and
offset hours below 24 and minutes below 60. The resulting UTC whole-second timestamp must
be in `0..99999999999` (upper bound exclusive), the range accepted by the native archive
writer. Anything else is refused.

Observed today:

| `staged_at` | native | Python |
| --- | --- | --- |
| `2026-12-30 00:00:00Z` (space) | refuse | refuse |
| `20261230T000000Z` (basic form) | refuse | refuse |
| `2026-12-30T00:00:00+0000` | refuse | refuse |
| `2026-12-30T00:00:00.Z` (empty fraction) | refuse | refuse |
| no zone, lower-case `t` `z`, second `60` | refuse | refuse |
| no seconds, `,5` fraction | accept | accept |

Both writers enforce this rule for proofs. Comma fractions remain accepted.

If `staged_at` is absent or an empty string, it is the newest `YYYYMMDD-HHMM` prefix among the artifact
file names, read as UTC; entries without a string filename do not contribute. The writer adds `staged_at_source: "artifact_filename"`. With no
such name the input is refused. A present non-string `staged_at` is refused even if an artifact
filename could provide a time.

## 5. Duplicates

Rule: the key is the full `project` string and `task_id`. The packet with the latest `staged_at`
is published. On equal times the first in input order is kept, so an embedded packet beats an
external one.

Both writers compare fractions to nanoseconds.

**Gap against "zero silent dropping":** both writers now report each superseded packet by
its zero-based combined input index, project, task, timestamp, source and replacement source,
and print read/published/superseded counts. Sources identify the input path and embedded index,
external proof path, or (Python only) extra-file line. Rule: one stderr line for every packet not published, giving
project, task_id, its origin, its `staged_at` and the origin that replaced it. End with
`proofs: read N, published P, superseded S`, where N = P + S.

Open: whether superseded packets should also be stored in the archive. That changes the format,
so this draft does not propose it.

## 6. Rejection

Rule: one bad packet fails the whole export and leaves no output file. No packet is skipped. Both
writers do this today.

Rule (not yet met): the error names the origin (`embedded[3]`, or the `--proof` path), the field
and a stable code. It never prints packet contents.

| Code | Meaning |
| --- | --- |
| `proof.schema` | missing where required, or not v1 |
| `proof.field` | `project`, `task_id` or legacy `status` missing, blank or not a string |
| `proof.project` | lane name invalid |
| `proof.time` | `staged_at` invalid, or not derivable |
| `proof.number` | an out-of-range integer, overflowing or nonzero-underflowing decimal, or a non-JSON numeric constant |
| `proof.provenance` | a writer-generated provenance field would overwrite input |

Both writers report `proof.schema`, `proof.field`, `proof.project`, `proof.time` and
`proof.provenance` with the
field and source. For external `--proof` files, both writers also report `proof.number` with the source for
out-of-range or underflowing JSON numbers, but do not identify the precise field. Python also
classifies `NaN` and `Infinity`; native rejects them as malformed JSON. Python also reports
`proof.number` with the file and line for `--extra` proof records. Numeric errors in the main
input and non-proof extra records still use generic errors.

## 7. Provenance

Rule: the published record is the input packet with only these additions: `schema` and
`schema_inferred` (legacy), `staged_at` and `staged_at_source` (derived time). The writer never
rewrites or removes an input field.

Open: a packet that arrives with its own `schema_inferred` or `staged_at_source` is published
as given, so a reader cannot tell it from a writer's mark. Proposal: refuse these two keys in
raw and external input. Both writers refuse an input `schema_inferred` when normalizing a legacy packet and an input
`staged_at_source` when deriving a time, preventing either field from being overwritten.

The record does not say whether it came from embedded or external input. Open: add it or not.

## 8. Conformance

`conformance.py` runs one shared set of cases against both writers and compares accept or
refuse, published records and project-to-lane binding with sections 2 to 7. Its `KNOWN` table lists the gaps:

| Writer | Gap |
| --- | --- |
| both | accept caller-supplied provenance markers when no normalization is needed |

The run fails when a result differs from that table, so a fix must also remove its entry.

The shared suite does not cover `proof.number`, Python extra-file source reporting, or the
decision-card lane difference (section 3). `integers-test.py` checks numeric refusals in the
main input and external proofs; for external proofs it also checks `proof.number` and the
source path, except that native `NaN` and `Infinity` are generic JSON errors. It verifies
that rejected exports leave no output file. `test_extra_proof.py` covers Python extra-file
source reporting.

Qualifying the rules on the real fleet archive in a browser is OUTSTANDING.
