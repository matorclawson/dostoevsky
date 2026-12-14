#!/usr/bin/env python3
"""Compare complete ranked ANN results with exact vector neighbours."""
import argparse
import hashlib
import json
from pathlib import Path

from validate_inputs import identifier


def ranked(path, docs, queries, k):
    raw = path.read_bytes()
    rows = {q: {} for q in queries}
    seen = {q: set() for q in queries}
    for n, line in enumerate(raw.decode('utf-8').splitlines(), 1):
        fields = line.split('\t')
        if len(fields) != 3:
            raise ValueError(f'{path}:{n}: expected query ID, document ID, rank')
        q, d, r = fields
        if q not in rows or d not in docs or not r.isascii() or not r.isdecimal():
            raise ValueError(f'{path}:{n}: invalid ID or rank')
        rank = int(r)
        if rank < 1 or rank in rows[q] or d in seen[q]:
            raise ValueError(f'{path}:{n}: duplicate or invalid rank or document')
        rows[q][rank] = d
        seen[q].add(d)
    for q in queries:
        if len(rows[q]) < k or set(rows[q]) != set(range(1, len(rows[q]) + 1)):
            raise ValueError(f'{path}: incomplete or non-contiguous results for {q}')
    return rows, hashlib.sha256(raw).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'exact', 'ann', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--k', type=int, required=True)
    a = p.parse_args()
    try:
        dr = a.documents.read_bytes(); qr = a.queries.read_bytes()
        docs = dr.decode('utf-8').splitlines()
        queries = []
        for line in qr.decode('utf-8').splitlines():
            qid, sep, query = line.partition('\t')
            if not sep or not identifier(qid) or not query.strip():
                raise ValueError('invalid canonical query')
            queries.append(qid)
        if (not docs or not queries or any(not identifier(x) for x in docs)
                or len(set(docs)) != len(docs) or len(set(queries)) != len(queries)):
            raise ValueError('empty, invalid or duplicate canonical IDs')
        if not 1 <= a.k <= len(docs):
            raise ValueError('k must be between 1 and corpus size')
        exact, eh = ranked(a.exact, set(docs), queries, a.k)
        ann, ah = ranked(a.ann, set(docs), queries, a.k)
        per = [{'id': q, 'recall': len({exact[q][r] for r in range(1, a.k + 1)} &
                                          {ann[q][r] for r in range(1, a.k + 1)}) / a.k} for q in queries]
        result = {'metric': 'ANN recall against exact top-k', 'k': a.k, 'query_count': len(queries),
                  'mean': sum(row['recall'] for row in per) / len(per), 'per_query': per,
                  'documents_sha256': hashlib.sha256(dr).hexdigest(), 'queries_sha256': hashlib.sha256(qr).hexdigest(),
                  'exact_sha256': eh, 'ann_sha256': ah,
                  'tie_policy': 'exact ranking determines the top-k set; ties at the boundary may penalize equivalent neighbours'}
        with a.out.open('x', encoding='utf-8') as out:
            json.dump(result, out, indent=2, allow_nan=False); out.write('\n')
    except (ValueError, OSError, UnicodeError) as error:
        p.exit(1, f'ANN recall failed: {error}\n')


if __name__ == '__main__':
    main()
