#!/usr/bin/env python3
"""Validate resource samples and summarize live samples wholly within a query window."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics

p = argparse.ArgumentParser(description=__doc__)
for name in ('query-receipt', 'sampler-receipt', 'samples', 'out'):
    p.add_argument('--' + name, type=Path, required=True)
p.add_argument('--min-samples', type=int, default=10)
a = p.parse_args()
if a.min_samples < 1:
    p.error('min-samples must be positive')
qraw, sraw, rraw = a.query_receipt.read_bytes(), a.samples.read_bytes(), a.sampler_receipt.read_bytes()
q, sampler = json.loads(qraw), json.loads(rraw)
if sampler.get('status') != 'verified' or sampler.get('client_exit_code') != 0:
    raise ValueError('sampler receipt is not successful')
if sampler.get('samples_sha256') != hashlib.sha256(sraw).hexdigest():
    raise ValueError('sample hash mismatch')
w = q['query_window_monotonic_ns']
start, end = w['start'], w['end']
if not isinstance(start, int) or not isinstance(end, int) or not 0 < start < end:
    raise ValueError('invalid query window')
rows = [json.loads(line) for line in sraw.decode('utf-8').splitlines()]
if len(rows) != sampler['samples']:
    raise ValueError('sample count mismatch')
valid = []
excluded = {'outside_window': 0, 'not_live': 0}
identities = {}
previous = -1
for row in rows:
    a_ns, b_ns = row['sample_start_monotonic_ns'], row['sample_end_monotonic_ns']
    if not isinstance(a_ns, int) or not isinstance(b_ns, int) or a_ns < previous or b_ns < a_ns:
        raise ValueError('invalid sample timestamps')
    previous = a_ns
    for role in ('service', 'client'):
        proc = row[role]
        if proc['pid'] != sampler[role + '_pid'] or not isinstance(proc['rss_kib'], int) or proc['rss_kib'] < 0 or not isinstance(proc['state'], str) or not proc['state']:
            raise ValueError('invalid process sample')
        identity = (proc['pid'], proc['started'])
        if role in identities and identities[role] != identity:
            raise ValueError('process identity changed')
        identities[role] = identity
    if a_ns < start or b_ns > end:
        excluded['outside_window'] += 1
    elif any(row[r]['rss_kib'] == 0 or row[r]['state'].startswith('Z') for r in ('service', 'client')):
        excluded['not_live'] += 1
    else:
        valid.append(row)
summary = {'status': 'sufficient' if len(valid) >= a.min_samples else 'insufficient',
           'min_samples': a.min_samples, 'valid_samples': len(valid), 'excluded': excluded,
           'query_window_monotonic_ns': w, 'sample_count': len(rows),
           'query_receipt_sha256': hashlib.sha256(qraw).hexdigest(),
           'sampler_receipt_sha256': hashlib.sha256(rraw).hexdigest(),
           'samples_sha256': hashlib.sha256(sraw).hexdigest(),
           'boundary': 'sample pairs wholly inside query loop, positive RSS and non-zombie states; sampled PID RSS excludes descendants and may miss peaks'}
if valid:
    for role in ('service', 'client'):
        values = [row[role]['rss_kib'] for row in valid]
        summary[role] = {'median_sampled_rss_kib': statistics.median(values), 'max_sampled_rss_kib': max(values)}
with a.out.open('x', encoding='utf-8') as out:
    json.dump(summary, out, indent=2, allow_nan=False)
    out.write('\n')
