#!/usr/bin/env python3
"""Validate frozen IDs: docs (one ID/line), queries (ID<TAB>text), qrels (ID<TAB>ID<TAB>grade)."""
import argparse
import hashlib
import json
from pathlib import Path


def read(path):
    raw = path.read_bytes()
    return raw, raw.decode('utf-8').splitlines()


def identifier(value):
    return bool(value) and not any(c.isspace() for c in value)


def validate_snapshot(inputs):
    """Validate and hash the same (raw bytes, decoded lines) snapshots."""
    docs, queries, pairs = set(), set(), set()
    for n, line in enumerate(inputs[0][1], 1):
        if not identifier(line) or line in docs:
            raise ValueError(f'documents line {n}: invalid or duplicate ID')
        docs.add(line)
    for n, line in enumerate(inputs[1][1], 1):
        qid, sep, query = line.partition('\t')
        if not sep or not identifier(qid) or not query.strip() or qid in queries:
            raise ValueError(f'queries line {n}: invalid or duplicate query')
        queries.add(qid)
    if not docs or not queries:
        raise ValueError('documents and queries must be nonempty')
    judged, relevant = set(), set()
    for n, line in enumerate(inputs[2][1], 1):
        fields = line.split('\t')
        if len(fields) != 3:
            raise ValueError(f'qrels line {n}: expected three tab-separated fields')
        qid, did, grade = fields
        if qid not in queries or did not in docs or (qid, did) in pairs:
            raise ValueError(f'qrels line {n}: unknown or duplicate ID pair')
        try:
            score = int(grade)
        except ValueError:
            raise ValueError(f'qrels line {n}: grade must be an integer') from None
        if score < 0:
            raise ValueError(f'qrels line {n}: negative grade')
        pairs.add((qid, did))
        judged.add(qid)
        if score > 0:
            relevant.add(qid)
    if judged != queries or relevant != queries:
        raise ValueError(f'queries without judgments: {len(queries - judged)}; without positive judgments: {len(queries - relevant)}')
    return {'documents': len(docs), 'queries': len(queries), 'qrels': len(pairs),
            'sha256': {label: hashlib.sha256(raw).hexdigest() for label, (raw, _) in zip(('documents', 'queries', 'qrels'), inputs)}}


def validate(doc_path, query_path, qrel_path):
    return validate_snapshot([read(p) for p in (doc_path, query_path, qrel_path)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'qrels'):
        parser.add_argument('--' + name, required=True, type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(validate(args.documents, args.queries, args.qrels), sort_keys=True))
    except (ValueError, UnicodeError, OSError) as error:
        parser.exit(1, f'input validation failed: {error}\n')


if __name__ == '__main__':
    main()
