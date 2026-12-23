# Compartment commits by batch size

`bench.py` compares two builds of the Python module's compartments: throughput, p50 and p99 ack, reopen latency and peak RSS at 1, 64 and 1024 rows a commit, and, where a build has a group writer, 1, 8 and 16 threads sharing it.

```sh
python3 benchmarks/compartment/bench.py control=<dir with pydostoevsky> candidate=<dir with pydostoevsky> --repeats 5
```

Build each module with the `sdk18` feature (`python3 scripts/python_binding_test.py` leaves one in `.dev/python/sdk18`). `TMPDIR` chooses the disk measured.

## Results, 2026-12-23, macOS arm64

Control: `366bf9cd` (compartments before anchors, #250). Candidate: `9191a075` (#253). Medians of five repeats; raw lines in `2026-12-23-darwin-arm64.jsonl`. The machine was busy (load average 19.5 before the run, 9.1 after), so compare the columns with each other, not with other hosts. These lines predate the script's check of which module each build loads; the control's module has no group writer and ran no group cells, and the candidate's ran them.

| rows a commit | build | rows/s | p50 ack ms | p99 ack ms | reopen ms | peak RSS MiB |
|---|---|---|---|---|---|---|
| 1 | control | 156 | 6.7 | 16.9 | 31 | 28 |
| 1 | candidate | 92 | 8.3 | 24.1 | 34 | 29 |
| 64 | control | 10,140 | 5.0 | 16.0 | 13 | 44 |
| 64 | candidate | 5,798 | 8.6 | 24.0 | 19 | 43 |
| 1024 | control | 110,335 | 7.9 | 24.9 | 14 | 72 |
| 1024 | candidate | 77,210 | 11.1 | 24.0 | 27 | 72 |

One row a commit, candidate only, threads sharing a group writer:

| threads | rows/s | p50 ack ms | p99 ack ms |
|---|---|---|---|
| 1 | 94 | 8.1 | 23.8 |
| 8 | 236 | 32.0 | 98.0 |
| 16 | 308 | 40.2 | 146.6 |

## Reading them

- The candidate commits at 57% to 70% of the control's rate. It syncs twice a commit (WAL, then anchor) where the control syncs once; each full sync here took about 4 to 7 ms by the same temporary log.
- The control's p50 ranged from 4.4 to 7.9 ms between repeats at one row, so the 1-row p50 gap is less certain than the rate gap.
- Sixteen threads get 3.3 times one thread's rate, not the 8 that groups of eight would allow on syncs alone. A temporary timing log, which is not part of the script or the raw lines, showed that a group of eight spends about 9 to 10 ms of its roughly 23 ms handing its batches to the live index, against 0.03 ms for a single batch: the index worker does not keep up with many small batches and its queue blocks the commit thread. A longer queue (16 for 4) did not change the rate.

Not measured: Linux.
