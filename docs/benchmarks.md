# Benchmarks

The historical speed and memory figures on this page were measured on the **Go engine**, except where a section identifies another engine. They are not current Rust performance claims. The [retrieval comparison](#retrieval-dostoevsky-mem-and-lucene-on-browsecomp-plus) at the end measures the memory store's search, which is Rust.

## Measured results: native protocol server

Python clients, one 512-byte record per request (**no batching**), durable acknowledgment, 2,048 timed messages per cell, five rounds, loopback on one Linux ARM64 host with ext4. Dostoevsky ran `dostoevsky-server` at commit `ed99753f` **with segmented storage, which is opt-in and not the default**. Median records per second (median p99 in ms):

| Producers | Dostoevsky (native) | Redis Streams | NATS JetStream | Kafka |
|---:|---:|---:|---:|---:|
| 1 | 619 (4.5) | 587 (5.1) | 468 (5.4) | 215 (10.3) |
| 8 | 2,268 (10.1) | 2,128 (8.3) | 626 (26.9) | 302 (46.1) |
| 32 | 5,059 (13.4) | 4,306 (52.9) | 712 (83.9) | 281 (176.8) |

* Faster than JetStream and Kafka in these unbatched runs (in an earlier run without Redis, one Dostoevsky trial at 1 producer fell inside JetStream's range).
* p99 lower than Redis at 32 producers.
* **No throughput difference from Redis is established** at 1, 8 or 32 producers: the trials overlap. Redis ran without publish deduplication.
* **Not the smallest memory.** Server memory in MiB, as median resident size when ready (`VmRSS`) and the range of per-cell median peaks: Redis 7.5 and 9.1 to 10.8; JetStream 13.9 and 21.9 to 28.3; Dostoevsky 18.2 and 26.5 to 31.6; Kafka 394 and 418 to 424. A peak is the process's lifetime high-water mark (`VmHWM`) read at the end of each cell, so a later cell can carry an earlier cell's peak.
* These are short runs over a short history. They say nothing about sustained rates, batching or long histories.

Every trial line, including the runs without Redis and the two failed runs, is in [docs/results](results/README.md).

## Measured results: language clients

**Redis Streams has the highest throughput in all 12 cells below.** Dostoevsky was measured **over HTTP/1.1** through its gateway; Kafka, NATS and Redis used their native protocols. These numbers say nothing about Dostoevsky's native protocol, which is measured [above](#measured-results-native-protocol-server).

Median records per second (median p99 in ms), 5 trials of 120 s each, 512-byte records, acknowledged after each engine's durable acknowledgment, loopback on one Linux ARM64 host with ext4:

| Client | Producers | Dostoevsky (HTTP) | Kafka 4.4.0 | NATS 2.15.3 JetStream | Redis 8.12.0 Streams |
|---|---:|---:|---:|---:|---:|
| Python | 1 | 561 (4.44) | 339 (7.45) | 500 (4.76) | 625 (4.27) |
| Python | 8 | 1,908 (9.46) | 407 (37.70) | 740 (21.38) | 2,395 (7.83) |
| Python | 32 | 2,825 (26.88) | 405 (141.60) | 804 (69.87) | 5,505 (14.94) |
| JavaScript | 1 | 270 (7.16) | 351 (7.09) | 581 (4.27) | 643 (4.10) |
| JavaScript | 8 | 1,309 (22.47) | 407 (37.70) | 778 (18.42) | 2,756 (6.74) |
| JavaScript | 32 | 2,181 (51.83) | 376 (150.32) | 798 (71.27) | 8,249 (8.06) |
| Java | 1 | 490 (5.15) | 353 (7.67) | 639 (4.14) | 709 (3.90) |
| Java | 8 | 1,980 (10.34) | 389 (43.77) | 833 (18.97) | 3,218 (5.92) |
| Java | 32 | 3,403 (23.15) | 376 (172.78) | 797 (76.41) | 9,046 (8.56) |
| Rust, before the fix below | 1 | 23 (48.35) | 371 (6.67) | 675 (3.86) | 735 (3.82) |
| Rust, before the fix below | 8 | 185 (48.83) | 415 (37.70) | 828 (19.16) | 3,218 (6.48) |
| Rust, before the fix below | 32 | 735 (49.81) | 402 (138.81) | 864 (66.47) | 10,299 (7.45) |

Latency percentiles are upper bin edges, at most 1% above the true value. All 240 trials completed, and every acknowledged record was read back.

* **Server memory:** the Dostoevsky gateway's median peak was 13 to 36 MiB, the smallest in all 36 comparisons of this run. The later native-server runs did not repeat that: JetStream and Redis used less. The figure is the sum of each server process's highest sampled resident peak (`VmHWM`): the peaks need not occur at the same time, and pages shared between processes (Redis's append-only-file children) can be counted more than once. NATS used 67 to 76 MiB and Kafka 567 to 645 MiB; Redis's lowest was 53 MiB, and it grows with the records it holds in memory. Whether Dostoevsky's memory stays flat as history grows was **not measured** by this run.
* **Where Dostoevsky loses besides Redis:** NATS is faster with one producer in Java, JavaScript and Rust; Kafka is faster with one producer in JavaScript; the unfixed Rust client was behind every competitor at 1 and 8 producers, and behind NATS and Redis at 32. The Dostoevsky client processes in JavaScript and Java used more memory than most or all competitor clients in those languages.

Durability settings:

| Engine | Server | Producer |
|---|---|---|
| Dostoevsky | `fdatasync` before acknowledgment; concurrent writers share syncs | one record per HTTP request, no retries |
| Redis | `appendonly yes`, `appendfsync always`, `save ""` | one `XADD` per record, no retries |
| NATS JetStream | `sync_interval: always`, file storage, 1 replica | each publish awaits its ack, no retries |
| Kafka | `log.flush.interval.messages=1`, `min.insync.replicas=1`, replication factor 1 (fsync per message is inferred from the setting) | `acks=all`, no idempotence, no retries; `linger.ms=0` where set (Python also `batch.num.messages=1`), KafkaJS one message per send |

These settings are read from the source; the run did not trace `fsync` calls. Source commit `d7b967ae805b14817b47a8c83314f3735e100198`. The [trial lines](results/2026-11-26-language-clients.log) are published; They are the lines of that run's `languages.log` (SHA-256 `e348999f1f97e75975a3d557e59b189b621a996e7bab3021311ac32d67682102`); `HOST.log` SHA-256 `f94a43ce457981f8d76128099a1ebb73caae675d09cfbe2d73a6987fac0201ca` is the run's host record. Both digests are of original files held privately.

### Rust: the `TCP_NODELAY` fix

The Rust client stalled for about 43 ms per request. [PR 74](https://github.com/rodriveracom/dostoevsky/pull/74), now on `main`, sets `TCP_NODELAY`. A separate alternating A/B on the same host, Dostoevsky only, 5 rounds of 120 s, 30 of 30 trials passing:

| Producers | Before, records/s | After, records/s | Before p99 ms | After p99 ms |
|---:|---:|---:|---:|---:|
| 1 | 23 | 587 | 52.35 | 5.15 |
| 8 | 182 | 2,419 | 54.48 | 8.31 |
| 32 | 728 | 6,617 | 52.35 | 10.65 |

The [trial lines](results/2026-11-27-rust-nodelay-ab.log) are published; They are the run's per-trial log lines with the arm added; `HOST.log` SHA-256 `baae763942642f13ca52f6a45edf7c5260955367123e08435c1d29df82f0d27c` is the run's host record, held privately. These rows come from a different run and are not a head-to-head with the table above.

## Measured results: embedded Go library

**Durable topics and stateful stream processing that you embed in a Go program: no broker, no dependencies, standard library only.**

| | Dostoevsky | Embedded JetStream | Receipt |
|---|---:|---:|---|
| Throughput, 32 producers, median | **36,422 msg/s** (9x) | 4,020 msg/s | [publisher gate](publisher-gate-results.txt) |
| Peak memory, 32 producers, median | **11.1 MiB** (4x less) | 43.6 MiB | [publisher gate](publisher-gate-results.txt) |
| Runtime dependencies | **none** | NATS server and client | the historical Go engine module |

Synchronous, fsync-backed publishes of 512-byte records to one topic, five alternating trials per point, on shared Linux AMD64 with an overlay filesystem and `GOMAXPROCS=2`. Medians are in [the table](publisher-gate.md); the chart shows every trial. Dostoevsky reopens much more slowly: it replays its whole journal when it opens (that run did not profile where the time goes), and on the ARM64 gate 16,000 records took about 200 ms against 14.5 to 16.9 ms for JetStream (see [reopen time](publisher-gate.md)). The table and chart here are from the AMD64 run; the ARM64 run of the same gate is in [publisher-gate.md](publisher-gate.md), and no macOS numbers are published. Reported percentiles from the newer benchmark receipts are upper bounds, at most 1% above the true value (the upper edge of a 1% histogram bin) for latencies from 1 microsecond to about 6.5 hours; outside that range the bound does not hold; older receipts use the exact sample value, and the two are never drawn in one chart.

<p align="center">
<img src="img/throughput.svg" alt="Median messages per second at 1, 8 and 32 producers: Dostoevsky 4,005, 13,252 and 36,422; embedded JetStream 3,185, 3,384 and 4,020.">
</p>

<p align="center">
<img src="img/memory.svg" alt="Peak memory in the publisher gate: at 32 producers the median is 11.1 MiB for Dostoevsky and 43.6 MiB for embedded JetStream.">
</p>

## Retrieval: dostoevsky-mem and Lucene on BrowseComp-Plus

On BrowseComp-Plus, retrieval only (830 queries, 100,195 documents; the 265 documents over 1,000,000 bytes were cut to that size, and both systems searched the same cut text), with BM25 at k1 = 1.2 and b = 0.75, [dostoevsky-mem](../rust/crates/dostoevsky-memory/README.md) (`--rank bm25`) returned more of the judged documents than Lucene (Anserini 1.7.1, English analyser with Porter stemming and stopword removal). Means over the queries, 95% bootstrap intervals in brackets:

| judgements | measure | dostoevsky-mem | Lucene | difference (paired) |
|---|---|---|---|---|
| evidence | nDCG@10 | 0.049 [0.041, 0.058] | 0.034 [0.027, 0.041] | +0.016 [0.011, 0.021] |
| evidence | recall@100 | 0.113 [0.100, 0.126] | 0.091 [0.080, 0.103] | +0.021 [0.014, 0.029] |
| evidence | recall@1000 | 0.244 [0.228, 0.261] | 0.225 [0.208, 0.241] | +0.020 [0.010, 0.029] |
| gold | nDCG@10 | 0.048 [0.037, 0.060] | 0.033 [0.024, 0.043] | +0.016 [0.009, 0.023] |
| gold | recall@100 | 0.137 [0.117, 0.156] | 0.114 [0.096, 0.132] | +0.022 [0.011, 0.034] |
| gold | recall@1000 | 0.275 [0.251, 0.299] | 0.261 [0.237, 0.286] | +0.014 [-0.001, 0.028] |

Both systems score low in absolute terms: each query is sent as written, with no reranking and no agent. On gold recall@1000 the two are not distinguishable. The parameters were not tuned for either system. The two differ in more than the engine: dostoevsky-mem also indexes the parts of compound words and suffix-folded stems (weight 0.75), drops no stopwords and counts each query word once; Lucene weights a repeated query word by its count.

Commands, inputs, per-query scores and the control runs are in [benchmarks/retrieval](../benchmarks/retrieval/README.md).
