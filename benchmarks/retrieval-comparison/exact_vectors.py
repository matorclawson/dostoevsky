#!/usr/bin/env python3
"""Produce exact cosine neighbours from canonical ID/vector JSONL files."""
import argparse
import hashlib
import heapq
import json
import math
import sys
from pathlib import Path

from validate_inputs import identifier


def read_vectors(path, expected):
    raw = path.read_bytes()
    vectors = {}
    dimension = None
    for line_no, line in enumerate(raw.decode('utf-8').splitlines(), 1):
        row = json.loads(line)
        if not isinstance(row, dict) or set(row) != {'id', 'vector'}:
            raise ValueError(f'{path}:{line_no}: expected id and vector')
        key, vec = row['id'], row['vector']
        if not isinstance(key, str) or not key or key in vectors or not isinstance(vec, list) or not vec:
            raise ValueError(f'{path}:{line_no}: invalid or duplicate ID or vector')
        if any(isinstance(x, bool) or not isinstance(x, (int, float)) or not math.isfinite(x) for x in vec):
            raise ValueError(f'{path}:{line_no}: non-finite or non-numeric component')
        if dimension is None:
            dimension = len(vec)
        if len(vec) != dimension:
            raise ValueError(f'{path}:{line_no}: inconsistent dimension')
        norm = math.hypot(*vec)
        if not math.isfinite(norm) or norm == 0:
            raise ValueError(f'{path}:{line_no}: invalid norm')
        vectors[key] = tuple(x / norm for x in vec)
    if set(vectors) != set(expected):
        raise ValueError(f'{path}: vector IDs do not match canonical IDs')
    return vectors, dimension, hashlib.sha256(raw).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for arg in ('documents', 'queries', 'document-vectors', 'query-vectors', 'out', 'receipt'):
        p.add_argument('--' + arg, type=Path, required=True)
    p.add_argument('--k', type=int, default=100)
    a = p.parse_args()
    try:
        docs_raw = a.documents.read_bytes()
        queries_raw = a.queries.read_bytes()
        docs = docs_raw.decode('utf-8').splitlines()
        queries = []
        for line in queries_raw.decode('utf-8').splitlines():
            qid, sep, query = line.partition('\t')
            if not sep or not identifier(qid) or not query.strip():
                raise ValueError('invalid canonical query')
            queries.append(qid)
        if (not docs or not queries or any(not identifier(x) for x in docs)
                or len(set(docs)) != len(docs) or len(set(queries)) != len(queries)):
            raise ValueError('empty, invalid or duplicate canonical IDs')
        if not 1 <= a.k <= len(docs):
            raise ValueError('k must be between 1 and corpus size')
        dv, dd, dh = read_vectors(a.document_vectors, docs)
        qv, qd, qh = read_vectors(a.query_vectors, queries)
        if dd != qd:
            raise ValueError('document and query dimensions differ')
        # Break equal-score ties by canonical ID, consistently across runs.
        run_digest = hashlib.sha256()
        with a.out.open('xb') as out:
            for qid in queries:
                scores = ((-math.fsum(x * y for x, y in zip(qv[qid], dv[did])), did) for did in docs)
                for rank, (_, did) in enumerate(heapq.nsmallest(a.k, scores), 1):
                    line = f'{qid}\t{did}\t{rank}\n'.encode('utf-8')
                    out.write(line)
                    run_digest.update(line)
        receipt = {'metric': 'exact cosine', 'tie_break': 'ascending document ID', 'k': a.k,
                   'dimension': dd, 'document_count': len(docs), 'query_count': len(queries),
                   'documents_sha256': hashlib.sha256(docs_raw).hexdigest(),
                   'queries_sha256': hashlib.sha256(queries_raw).hexdigest(),
                   'document_vectors_sha256': dh, 'query_vectors_sha256': qh,
                   'run_sha256': run_digest.hexdigest(), 'python': sys.version}
        with a.receipt.open('x', encoding='utf-8') as out:
            json.dump(receipt, out, indent=2, allow_nan=False)
            out.write('\n')
    except (ValueError, OSError, UnicodeError, OverflowError, TypeError) as error:
        p.exit(1, f'exact vectors failed: {error}\n')


if __name__ == '__main__':
    main()
