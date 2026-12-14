#!/usr/bin/env python3
"""Cross-check a top-100 exact run with an independent NumPy cosine implementation."""
import argparse
import hashlib
import json
from pathlib import Path
import numpy as np

p = argparse.ArgumentParser(description=__doc__)
for name in ('documents', 'queries', 'document-vectors', 'query-vectors', 'exact', 'out'):
    p.add_argument('--' + name, type=Path, required=True)
a = p.parse_args()
docs = a.documents.read_text().splitlines()
queries = [line.split('\t', 1)[0] for line in a.queries.read_text().splitlines()]
def matrix(path, ids):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if [row['id'] for row in rows] != ids:
        raise ValueError('vector IDs or ordering differ')
    values = np.asarray([row['vector'] for row in rows], dtype=np.float64)
    if values.ndim != 2 or not np.isfinite(values).all():
        raise ValueError('invalid vector matrix')
    norms = np.linalg.norm(values, axis=1)
    if (norms == 0).any():
        raise ValueError('zero vector')
    return values / norms[:, None]
dv = matrix(a.document_vectors, docs)
qv = matrix(a.query_vectors, queries)
if dv.shape[1] != qv.shape[1]:
    raise ValueError('dimension mismatch')
exact_bytes = a.exact.read_bytes()
rows = [line.split('\t') for line in exact_bytes.decode('utf-8').splitlines()]
if len(rows) != len(queries) * 100:
    raise ValueError('incorrect exact run length')
ids = np.asarray(docs)
minimum_boundary_gap = float('inf')
for index, qid in enumerate(queries):
    chunk = rows[index * 100:(index + 1) * 100]
    if [r[0] for r in chunk] != [qid] * 100 or [r[2] for r in chunk] != list(map(str, range(1, 101))):
        raise ValueError(f'{qid}: unexpected query or ranks')
    scores = dv @ qv[index]
    order = np.lexsort((ids, -scores))
    expected = [docs[i] for i in order[:100]]
    if [r[1] for r in chunk] != expected:
        raise ValueError(f'{qid}: independent ranking differs')
    minimum_boundary_gap = min(minimum_boundary_gap, float(scores[order[99]] - scores[order[100]]))
result = {'status': 'verified', 'method': 'NumPy float64 normalized matrix-vector product and lexicographic ranking',
          'queries': len(queries), 'documents': len(docs), 'k': 100,
          'minimum_score_gap_at_100': minimum_boundary_gap, 'numpy_version': np.__version__,
          'exact_sha256': hashlib.sha256(exact_bytes).hexdigest()}
with a.out.open('x') as out:
    json.dump(result, out, indent=2, allow_nan=False)
    out.write('\n')
