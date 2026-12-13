#!/usr/bin/env python3
"""Verify deterministic put-many samples after reopen; stdout is raw JSONL.

Each timed lookup starts a CLI process, so latency includes process startup and
store open, not just the in-process lookup. No cache manipulation is performed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time

p = argparse.ArgumentParser()
p.add_argument('--cli', type=Path, required=True)
p.add_argument('--store', type=Path, required=True)
p.add_argument('--manifest', type=Path, required=True)
p.add_argument('--records', type=int, required=True)
a = p.parse_args()
if a.records < 1:
    p.error('records must be positive')
# Fixed, evenly spaced indices include both ends; up to 1,000 distinct rows.
# Each row produces one present and one absent process-level observation.
sample_count = min(1000, a.records)
indices = [0] if sample_count == 1 else [i * (a.records - 1) // (sample_count - 1) for i in range(sample_count)]
index_set = set(indices)
selected = {}
count = 0
with a.manifest.open(encoding='utf-8') as f:
    for count, line in enumerate(f, 1):
        if count - 1 in index_set:
            fields = line.rstrip('\n').split('\t')
            if len(fields) != 5:
                p.error('malformed selected manifest row')
            selected[count - 1] = fields
if count != a.records or len(selected) != len(indices):
    p.error('manifest row count differs from requested records')
failed = False
for index in indices:
    ident, digest, path, order, _ = selected[index]
    expected = Path(path).read_bytes()
    if hashlib.sha256(expected).hexdigest() != digest:
        p.error('input digest mismatch')
    for kind, target in [('present', ident), ('absent', ident.replace('/doc-', '/missing-', 1))]:
        if kind == 'absent' and target == ident:
            p.error('unexpected fixture ID format')
        start = time.monotonic_ns()
        result = subprocess.run([str(a.cli), 'mem', 'get', f'{target}/{order}', '--store', str(a.store)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
        elapsed = time.monotonic_ns() - start
        ok = (result.returncode == 0 and result.stdout == expected) if kind == 'present' else (result.returncode == 5 and not result.stdout)
        print(json.dumps({'row': index, 'kind': kind, 'id': target, 'exit': result.returncode, 'elapsed_ns': elapsed, 'stdout_bytes': len(result.stdout), 'stdout_sha256': hashlib.sha256(result.stdout).hexdigest(), 'stderr': result.stderr.decode('utf-8', 'replace'), 'ok': ok}, sort_keys=True), flush=True)
        failed |= not ok
sys.exit(1 if failed else 0)
