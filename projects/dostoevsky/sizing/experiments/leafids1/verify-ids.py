#!/usr/bin/env python3
"""Compare every CLI ids result with a put-many manifest, including duplicates."""
import argparse
import json
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('--manifest', type=Path, required=True)
p.add_argument('--ids', type=Path, required=True)
p.add_argument('--records', type=int, required=True)
a = p.parse_args()
if a.records < 1:
    p.error('records must be positive')
expected = {}
with a.manifest.open(encoding='utf-8') as source:
    for line in source:
        fields = line.rstrip('\n').split('\t')
        if len(fields) != 5:
            p.error('malformed manifest row')
        ident, digest, _, order, _ = fields
        key = (ident, int(order))
        if key in expected:
            p.error('duplicate manifest identity')
        expected[key] = digest
if len(expected) != a.records:
    p.error('manifest count mismatch')
with a.ids.open(encoding='utf-8') as source:
    rows = json.load(source)
if not isinstance(rows, list) or len(rows) != a.records:
    p.error('ids count mismatch')
seen = set()
for row in rows:
    key = (row['id'], row['order'])
    if key in seen or expected.get(key) != row['sha256']:
        p.error('duplicate, unexpected or mismatched identity')
    seen.add(key)
if len(seen) != len(expected):
    p.error('missing identities')
print(json.dumps({'expected': len(expected), 'observed': len(seen), 'matched': True}, sort_keys=True))
