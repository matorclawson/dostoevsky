# Benchmarks

Every figure in the first section comes from a harness in this repository, with its raw rows. It has been run by the maintainers only; nobody else has reproduced it yet.

## Ranked search in a compartment: open and first query

A compartment is an encrypted store with ranked search. It is a build feature (`sdk18`), not part of the published Python wheel. It can save its search view in the **default** format or, when a handle opts in, in the **paged** format, which reads posting lists as queries need them.

![Median and 95th percentile time to open a compartment and answer the first query, default and paged formats](docs/img/ranked-open.svg)

SciFact, 5,183 documents in 104 commits, 24 new processes per format, alternating. Times in ms.

| Format | Open + first query, median | p95 | Worst | Under 15 ms | Peak memory after first reply, MiB |
|---|---:|---:|---:|---:|---:|
| default | 25.6 | 36.7 | 44.4 | 0 of 24 | 47.7 |
| paged (opt-in) | 15.1 | 15.7 | 16.7 | 9 of 24 | 29.8 |

After the first query, per query, in ms. Each process computes its own p50 and p95 over its queries; the table gives the median of those across the 24 processes. These are not percentiles of all queries pooled, and not the p95 of start-up times above.

| Format | First pass over 299 more queries: p50 / p95 | All 300 again: p50 / p95 |
|---|---:|---:|
| default | 0.33 / 0.67 | 0.32 / 0.65 |
| paged (opt-in) | 0.53 / 1.04 | 0.32 / 0.65 |

The paged format starts faster and uses less memory, and is **slower on the first pass**: it reads each new term's postings when a query first asks for them.

### By the number of commits

The same documents written in larger or smaller batches, 12 processes per format. Opening reads the whole log, so more commits cost more.

![Median and 95th percentile open and first query time at 104, 519 and 5,183 commits](docs/img/ranked-commits.svg)

| Commits | default: median / p95 | paged: median / p95 |
|---:|---:|---:|
| 104 | 27.7 / 58.0 | 15.5 / 24.7 |
| 519 | 25.6 / 26.3 | 15.1 / 15.7 |
| 5,183 | 31.9 / 37.3 | 21.9 / 22.9 |

With 12 readings the p95 is the slowest one. Load was not recorded per row.

### Where this was measured

- **Machine:** Apple M4 Pro, macOS (Darwin 27.2.0, arm64), Rust 1.97.0, CPython 3.14.3, default compiler flags, 28 December 2026.
- **Code:** commit `1c1b1333`, which is `main` at `f121bbf9` plus the benchmark script.
- **Not a quiet machine:** it is shared with other work. The one-minute load was 4.0 to 8.7 during the first table and 8.7 down to 5.5 during the second.
- **Not measured:** Linux, x86-64, a cold disk (the operating system's cache was not dropped), and stores larger than SciFact.

### Reproduce it

See [benchmarks/ranked](benchmarks/ranked/README.md) for the dataset, the build and three commands. The results here, for programs: [docs/benchmarks-public.json](docs/benchmarks-public.json), with one row per process in [open](docs/results/2026-12-28-ranked-open-darwin-arm64.csv) and [commits](docs/results/2026-12-28-ranked-commits-darwin-arm64.csv).

## Other measurements

[docs/benchmarks.md](docs/benchmarks.md) holds the native protocol server and client comparisons with Redis Streams, NATS JetStream and Kafka, and the retrieval comparison with Lucene. Most of those speed figures were measured on the earlier Go engine and are **not** claims about the Rust code; each section says which engine it used.
