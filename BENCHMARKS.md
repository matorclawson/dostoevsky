# Benchmarks

Every figure in the first section comes from a harness in this repository, with its raw rows. It has been run by the project's own agents only; nobody outside the project has reproduced it.

## Ranked search in a compartment: open and first query

A compartment is an encrypted store with ranked search. It is a build feature (`sdk18`), not part of the published Python wheel. It can save its search view in the **default** format or, when a handle opts in, in the **paged** format, which reads posting lists as queries need them.

![Median and 95th percentile time to open a compartment and answer the first query, default and paged formats](docs/img/ranked-open.svg)

SciFact, 5,183 documents in 104 commits, 24 new processes per format, alternating, on macOS (Apple M4 Max). Times in ms. [Linux](#linux-aarch64) is slower.

| Format | Open + first query, median | p95 | Worst | Under 15 ms | Peak memory after first reply, MiB |
|---|---:|---:|---:|---:|---:|
| default | 23.0 | 23.8 | 24.1 | 0 of 24 | 56.0 |
| paged (opt-in) | 13.5 | 14.6 | 14.7 | 24 of 24 | 38.7 |

After the first query, per query, in ms. Each process computes its own p50 and p95 over its queries; the table gives the median of those across the 24 processes. These are not percentiles of all queries pooled, and not the p95 of start-up times above.

| Format | First pass over 299 more queries: p50 / p95 | All 300 again: p50 / p95 |
|---|---:|---:|
| default | 0.29 / 0.59 | 0.28 / 0.58 |
| paged (opt-in) | 0.47 / 0.93 | 0.29 / 0.59 |

The paged format starts faster and uses less memory, and is **slower on the first pass**: it reads each new term's postings when a query first asks for them.

### By the number of commits

The same documents written in larger or smaller batches, 12 processes per format. Opening reads the whole log, so more commits cost more.

![Median and 95th percentile open and first query time at 104, 519 and 5,183 commits](docs/img/ranked-commits.svg)

| Commits | default: median / p95 | paged: median / p95 |
|---:|---:|---:|
| 104 | 22.8 / 23.4 | 13.5 / 13.8 |
| 519 | 23.3 / 23.5 | 13.6 / 14.0 |
| 5,183 | 28.6 / 29.2 | 19.5 / 20.2 |

With 12 readings the p95 is the slowest one. Load was not recorded per row.

### Linux aarch64

The same Rust sources, data and returned hits as the macOS table, on a shared Linux aarch64 host, at commit `fa15930c` (macOS: `6a1217d0`). Times in ms.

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

- **macOS:** Apple M4 Max (16 cores), Darwin 27.2.0, arm64, CPython 3.14.10, 29 December 2026. The module was built with Rust 1.97.0 and default compiler flags on an Apple M4 Pro and measured on the M4 Max.
- **Linux:** kernel 7.0.0, aarch64, Rust 1.97.0, CPython 3.14.4, default compiler flags, 29 December 2026.
- **Code:** commit `6a1217d0` on macOS and `fa15930c` on Linux. The Rust sources are the same; only the benchmark scripts changed between them.
- **Not idle machines:** both are shared. The macOS host ran under an exclusive job lock, with some background load; competing builds were seen on the Linux host. One-minute load is known only at the start and end of each run. macOS: 4.0 and 4.3 (first table), 4.3 and 3.7 (by commits). Linux: 4.3 and 3.5, then 3.3 and 3.9.
- **Not measured:** x86-64, a cold disk (the operating system's cache was not dropped), and stores larger than SciFact.

### Reproduce it

See [benchmarks/ranked](benchmarks/ranked/README.md) for the dataset, the build and three commands. The macOS results, for programs: [docs/benchmarks-public.json](docs/benchmarks-public.json). One row per process: macOS [open](docs/results/2026-12-29-ranked-open-darwin-arm64.csv) and [commits](docs/results/2026-12-29-ranked-commits-darwin-arm64.csv), Linux [open](docs/results/2026-12-29-ranked-open-linux-aarch64.csv) and [commits](docs/results/2026-12-29-ranked-commits-linux-aarch64.csv).

## Other measurements

[docs/benchmarks.md](docs/benchmarks.md) holds the native protocol server and client comparisons with Redis Streams, NATS JetStream and Kafka, and the retrieval comparison with Lucene. Most of those speed figures were measured on the earlier Go engine and are **not** claims about the Rust code; each section says which engine it used.
