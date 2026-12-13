#!/usr/bin/env python3
"""Report prefix payload sums and distinct-length corpus cost, without writing data."""
import argparse
import hashlib
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("sizes", type=Path)
p.add_argument("--counts", type=int, nargs="+", default=[1_000_000, 3_000_000])
a = p.parse_args()
counts = set(a.counts)
if not counts or min(counts) < 1:
    p.error("counts must be positive")
h = hashlib.sha256()
seen = set()
total = 0
found = set()
with a.sizes.open("rb") as source:
    for i, line in enumerate(source, 1):
        h.update(line)
        n = int(line)
        if not 0 <= n <= 1_000_000:
            p.error("size outside memory record limit")
        seen.add(n)
        total += n
        if i in counts:
            print(f"records={i} payload_bytes={total} distinct_sizes={len(seen)} unique_payload_bytes={sum(seen)}")
            found.add(i)
print(f"sha256={h.hexdigest()}")
if found != counts:
    p.error("size list shorter than a requested count")
