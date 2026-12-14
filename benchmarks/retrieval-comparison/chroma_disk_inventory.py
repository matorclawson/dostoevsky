#!/usr/bin/env python3
"""Inventory a stopped, quiescent Chroma store without opening it for writes."""
import argparse
import hashlib
import json
import sqlite3
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--database', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = a.database.resolve(strict=True)
conn = sqlite3.connect((root / 'chroma.sqlite3').as_uri() + '?mode=ro&immutable=1', uri=True)
try:
    result = {'boundary': 'stopped quiescent store; read-only SQLite and file hashes; not index population proof',
              'collections': conn.execute('SELECT id,name,dimension,config_json_str FROM collections').fetchall(),
              'segments': conn.execute('SELECT id,type,scope,collection FROM segments').fetchall(),
              'metadata_counts': conn.execute('SELECT segment_id,COUNT(*) FROM embeddings GROUP BY segment_id').fetchall(),
              'sequence_ids': conn.execute('SELECT segment_id,seq_id FROM max_seq_id').fetchall(),
              'files': []}
    for path in sorted(root.rglob('*')):
        if path.is_symlink():
            raise ValueError('unexpected symlink in database')
        if path.is_file():
            result['files'].append({'path': str(path.relative_to(root)), 'size': path.stat().st_size,
                                    'sha256': hashlib.file_digest(path.open('rb'), 'sha256').hexdigest()})
    with a.out.open('x') as out:
        json.dump(result, out, indent=2, allow_nan=False)
        out.write('\n')
finally:
    conn.close()
