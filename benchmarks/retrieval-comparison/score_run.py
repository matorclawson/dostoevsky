#!/usr/bin/env python3
"""Score a complete ranked run TSV (query ID, document ID, rank) against canonical qrels."""
import argparse
import hashlib
import json
import math
from pathlib import Path

from validate_inputs import validate


def score(documents, queries, qrels, run):
    inputs = validate(documents, queries, qrels)
    docs = set(documents.read_text(encoding='utf-8').splitlines())
    query_ids = [line.split('\t', 1)[0] for line in queries.read_text(encoding='utf-8').splitlines()]
    grades = {qid: {} for qid in query_ids}
    for line in qrels.read_text(encoding='utf-8').splitlines():
        qid, did, grade = line.split('\t')
        grades[qid][did] = int(grade)
    ranked = {qid: {} for qid in query_ids}
    seen = {qid: set() for qid in query_ids}
    raw = run.read_bytes()
    for n, line in enumerate(raw.decode('utf-8').splitlines(), 1):
        fields = line.split('\t')
        if len(fields) != 3:
            raise ValueError(f'run line {n}: expected query ID, document ID, rank')
        qid, did, rank_text = fields
        if qid not in ranked or did not in docs or not rank_text.isascii() or not rank_text.isdecimal():
            raise ValueError(f'run line {n}: unknown ID or invalid rank')
        rank = int(rank_text)
        if rank < 1 or rank in ranked[qid] or did in seen[qid]:
            raise ValueError(f'run line {n}: duplicate document or rank, or rank below one')
        ranked[qid][rank] = did
        seen[qid].add(did)
    per_query = []
    for qid in query_ids:
        hits = ranked[qid]
        if not hits or set(hits) != set(range(1, len(hits) + 1)):
            raise ValueError(f'query {qid}: missing results or non-contiguous ranks')
        # Each query must supply the full requested depth, unless the corpus is smaller.
        if len(hits) < min(100, len(docs)):
            raise ValueError(f'query {qid}: fewer than min(100, corpus size) results')
        relevant = sum(g > 0 for g in grades[qid].values())
        row = {'id': qid}
        for k in (5, 10, 100):
            row[f'recall@{k}'] = sum(grades[qid].get(hits[r], 0) > 0 for r in range(1, min(k, len(hits)) + 1)) / relevant
        dcg = sum((2 ** grades[qid].get(hits[r], 0) - 1) / math.log2(r + 1) for r in range(1, min(10, len(hits)) + 1))
        ideal = sorted(grades[qid].values(), reverse=True)[:10]
        idcg = sum((2 ** grade - 1) / math.log2(i + 2) for i, grade in enumerate(ideal))
        row['ndcg@10'] = dcg / idcg
        per_query.append(row)
    metrics = ('recall@5', 'recall@10', 'recall@100', 'ndcg@10')
    return {'inputs': inputs, 'run_sha256': hashlib.sha256(raw).hexdigest(), 'query_count': len(per_query),
            'mean': {m: sum(row[m] for row in per_query) / len(per_query) for m in metrics}, 'per_query': per_query,
            'definition': 'positive grade is relevant; nDCG uses exponential gain; unjudged documents have grade zero'}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'qrels', 'run', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    a = p.parse_args()
    try:
        result = score(a.documents, a.queries, a.qrels, a.run)
        with a.out.open('x', encoding='utf-8') as dest:
            json.dump(result, dest, indent=2, allow_nan=False)
            dest.write('\n')
    except (ValueError, OSError, UnicodeError, OverflowError) as error:
        p.exit(1, f'scoring failed: {error}\n')


if __name__ == '__main__':
    main()
