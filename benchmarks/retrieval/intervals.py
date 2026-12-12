#!/usr/bin/env python3
"""Bootstrap over queries. Usage: intervals.py OUT.txt per-query-evidence.tsv per-query-golds.tsv

Every system is resampled with the same 10,000 draws of the 830 queries (seed 20261212), so the differences are paired.
The per-query values are trec_eval 9.0.8 output (-q -c), printed to four places."""
import random
import sys

METRICS = ["recall_5", "recall_100", "recall_1000", "ndcg_cut_10"]
PAIRS = [("mem-k1.2-b0.75", "lucene-cut-k1.2-b0.75"), ("mem-k0.9-b0.4", "lucene-cut-k0.9-b0.4"),
         ("mem-k1.2-b0.75", "mem-nostem-k1.2-b0.75"), ("mem-k1.2-b0.75", "mem-nocompound-k1.2-b0.75"),
         ("mem-nostem-k1.2-b0.75", "lucene-cut-k1.2-b0.75"), ("mem-nocompound-k1.2-b0.75", "lucene-cut-k1.2-b0.75")]
N, B = 830, 10000

out = open(sys.argv[1], "w")
rng = random.Random(20261212)
draws = [rng.choices(range(N), k=N) for _ in range(B)]
vectors = {}
for qrels, path in zip(("evidence", "golds"), sys.argv[2:4]):
    with open(path) as f:
        systems = f.readline().split()[2:]
        columns = {}
        for line in f:
            _, metric, *values = line.split()
            for system, v in zip(systems, values):
                columns.setdefault((system, qrels, metric), []).append(float(v))
    for key, v in columns.items():
        assert len(v) <= N, (key, len(v))
        vectors[key] = v + [0.0] * (N - len(v))


def interval(v):
    means = sorted(sum(map(v.__getitem__, d)) / N for d in draws)
    return sum(v) / N, means[249], means[9749]


out.write("system qrels metric mean low95 high95\n")
for (system, qrels, m), v in sorted(vectors.items()):
    out.write("%s %s %s %.4f %.4f %.4f\n" % ((system, qrels, m) + interval(v)))
out.write("\npaired_difference(first_minus_second) qrels metric mean low95 high95\n")
for first, second in PAIRS:
    for qrels in ("evidence", "golds"):
        for m in METRICS:
            v = [x - y for x, y in zip(vectors[(first, qrels, m)], vectors[(second, qrels, m)])]
            out.write("%s-minus-%s %s %s %+.4f %+.4f %+.4f\n" % ((first, second, qrels, m) + interval(v)))
