# Benchmarks

Every figure in the first section comes from a harness in this repository, with its raw rows. It has been run by the project's own agents only; nobody outside the project has reproduced it.

## Ranked search in a compartment: open and first query

A compartment is an encrypted store with ranked search. It is a build feature (`sdk18`), not part of the published Python wheel. It can save its search view in the **default** format or, when a handle opts in, in the **paged** format, which reads posting lists as queries need them.

![Median and 95th percentile time to open a compartment and answer the first query, default and paged formats](docs/img/ranked-open.svg)

SciFact, 5,183 documents in 104 commits, 24 new processes per format, alternating, on macOS (Apple M4 Pro). Times in ms. [Linux](#linux-aarch64) is slower.

| Format | Open + first query, median | p95 | Worst | Under 15 ms | Peak memory after first reply, MiB |
|---|---:|---:|---:|---:|---:|
| default | 25.0 | 25.5 | 34.3 | 0 of 24 | 47.6 |
| paged (opt-in) | 14.8 | 15.3 | 15.5 | 14 of 24 | 29.8 |

After the first query, per query, in ms. Each process computes its own p50 and p95 over its queries; the table gives the median of those across the 24 processes. These are not percentiles of all queries pooled, and not the p95 of start-up times above.

| Format | First pass over 299 more queries: p50 / p95 | All 300 again: p50 / p95 |
|---|---:|---:|
| default | 0.32 / 0.65 | 0.31 / 0.63 |
| paged (opt-in) | 0.51 / 0.99 | 0.32 / 0.63 |

The paged format starts faster and uses less memory, and is **slower on the first pass**: it reads each new term's postings when a query first asks for them.

### By the number of commits

The same documents written in larger or smaller batches, 12 processes per format. Opening reads the whole log, so more commits cost more.

![Median and 95th percentile open and first query time at 104, 519 and 5,183 commits](docs/img/ranked-commits.svg)

| Commits | default: median / p95 | paged: median / p95 |
|---:|---:|---:|
| 104 | 25.1 / 25.5 | 14.8 / 15.0 |
| 519 | 25.1 / 25.7 | 15.0 / 16.0 |
| 5,183 | 32.6 / 33.5 | 21.8 / 23.0 |

With 12 readings the p95 is the slowest one. Load was not recorded per row.

### Linux aarch64

The same commit, data and returned hits, on a shared Linux aarch64 host. Times in ms.

| Format | Open + first query, median | p95 | Worst | Under 15 ms | Peak memory after first reply, MiB |
|---|---:|---:|---:|---:|---:|
| default | 77.8 | 95.1 | 97.9 | 0 of 24 | 44.4 |
| paged (opt-in) | 30.9 | 37.8 | 37.9 | 0 of 24 | 26.3 |

First pass, p50 / p95 per query: default 0.82 / 1.70, paged 1.30 / 2.52.

| Commits | default: median / p95 | paged: median / p95 |
|---:|---:|---:|
| 104 | 77.8 / 125.2 | 32.3 / 39.1 |
| 519 | 76.6 / 105.4 | 32.3 / 42.9 |
| 5,183 | 81.8 / 154.5 | 44.2 / 107.9 |

### Where this was measured

- **macOS:** Apple M4 Pro, Darwin 27.2.0, arm64, Rust 1.97.0, CPython 3.14.3, default compiler flags, 29 December 2026.
- **Linux:** kernel 7.0.0, aarch64, Rust 1.97.0, CPython 3.14.4, default compiler flags, 29 December 2026.
- **Code:** commit `fa15930c` on both.
- **Not quiet machines:** both are shared with other work, and competing builds were seen on the Linux host. One-minute load is known only at the start and end of each run. macOS: 4.1 and 4.4 (first table), 4.4 and 4.8 (by commits). Linux: 4.3 and 3.5, then 3.3 and 3.9.
- **Not measured:** x86-64, a cold disk (the operating system's cache was not dropped), and stores larger than SciFact.

### Reproduce it

See [benchmarks/ranked](benchmarks/ranked/README.md) for the dataset, the build and three commands. The macOS results, for programs: [docs/benchmarks-public.json](docs/benchmarks-public.json). One row per process: macOS [open](docs/results/2026-12-29-ranked-open-darwin-arm64.csv) and [commits](docs/results/2026-12-29-ranked-commits-darwin-arm64.csv), Linux [open](docs/results/2026-12-29-ranked-open-linux-aarch64.csv) and [commits](docs/results/2026-12-29-ranked-commits-linux-aarch64.csv).

## Other measurements

[docs/benchmarks.md](docs/benchmarks.md) holds the native protocol server and client comparisons with Redis Streams, NATS JetStream and Kafka, and the retrieval comparison with Lucene. Most of those speed figures were measured on the earlier Go engine and are **not** claims about the Rust code; each section says which engine it used.
