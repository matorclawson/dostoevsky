#!/usr/bin/env python3
"""Summarize raw process-level sample JSONL using nearest-rank percentiles."""
import argparse
import json
import math
import re
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('input', type=Path)
p.add_argument('--records', type=int, required=True)
a = p.parse_args()
if a.records < 1:
    p.error('records must be positive')
n = min(1000, a.records)
indices = [0] if n == 1 else [i * (a.records - 1) // (n - 1) for i in range(n)]
expected = {(index, kind) for index in indices for kind in ('present', 'absent')}
seen = set()
values = {'present': [], 'absent': []}
with a.input.open(encoding='utf-8') as f:
    for line in f:
        # The guard writes its own preflight and finished lines to the same stream.
        if not line.startswith('{'):
            if re.fullmatch(r'\d+ (?:preflight|finished) available=\d+ stop_at=\d+\n?', line):
                continue
            p.error('unexpected non-JSON output')
        try:
            row = json.loads(line)
            key = (row['row'], row['kind'])
            latency = row['elapsed_ns']
            if key not in expected or key in seen or row['ok'] is not True or type(latency) is not int or latency < 0:
                raise ValueError('unexpected, duplicate, failed or invalid observation')
        except (ValueError, KeyError, TypeError) as exc:
            p.error(f'invalid observation: {exc}')
        seen.add(key)
        values[key[1]].append(latency)
if seen != expected:
    p.error('missing observations')
result = {'method': 'nearest-rank', 'unit': 'ns', 'scope': 'process startup, store open and lookup', 'kinds': {}}
for kind, samples in values.items():
    samples.sort()
    result['kinds'][kind] = {'count': len(samples), **{f'p{q}': samples[math.ceil(q * len(samples) / 100) - 1] for q in (50, 90, 99)}}
print(json.dumps(result, sort_keys=True))
