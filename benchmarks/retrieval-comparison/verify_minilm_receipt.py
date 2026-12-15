#!/usr/bin/env python3
"""Check a synthetic generator receipt against supplied input and output bytes.

This consistency check does not authenticate the receipt or runtime.
"""
import argparse
import hashlib
import json
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify(receipt, corpus, documents, queries, output):
    receipt_bytes = receipt.read_bytes()
    data = json.loads(receipt_bytes)
    for name, path in [('corpus', corpus), ('documents', documents), ('queries', queries)]:
        if data['source_sha256'][name] != digest(path):
            raise ValueError(f'{name} hash differs')
    for label in ('document', 'query'):
        path = output / f'{label}-vectors.jsonl'
        raw = path.read_bytes()
        if data['counts'][label]['sha256'] != hashlib.sha256(raw).hexdigest():
            raise ValueError(f'{label} vectors hash differs')
        rows = [json.loads(line) for line in raw.splitlines()]
        if len(rows) != data['counts'][label]['rows']:
            raise ValueError(f'{label} row count differs')
    if data['input_trace_sha256'] != digest(output / 'input-trace.json'):
        raise ValueError('input trace hash differs')
    return {'receipt_sha256': hashlib.sha256(receipt_bytes).hexdigest(), 'status': 'consistent',
            'authentication': 'none'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('receipt', 'corpus', 'documents', 'queries', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.receipt, args.corpus, args.documents, args.queries, args.output), sort_keys=True))


if __name__ == '__main__':
    main()
