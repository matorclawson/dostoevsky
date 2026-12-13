#!/usr/bin/env python3
"""Validate a dost_queries receipt and map exact engine keys to canonical ranked IDs."""
import argparse
import hashlib
import json
from pathlib import Path

from validate_inputs import identifier


def convert(receipt, mapping, documents, queries):
    doc_ids = documents.read_text(encoding='utf-8').splitlines()
    if not doc_ids or any(not identifier(x) for x in doc_ids) or len(set(doc_ids)) != len(doc_ids):
        raise ValueError('invalid document IDs')
    doc_ids = set(doc_ids)
    query_raw = queries.read_bytes()
    query_ids = []
    for line in query_raw.decode('utf-8').splitlines():
        qid, sep, query = line.partition('\t')
        if not sep or not identifier(qid) or not query.strip() or qid in query_ids:
            raise ValueError('invalid queries')
        query_ids.append(qid)
    if not query_ids:
        raise ValueError('empty queries')
    keys, mapped = {}, set()
    for n, line in enumerate(mapping.read_text(encoding='utf-8').splitlines(), 1):
        parts = line.split('\t')
        if len(parts) != 2 or not identifier(parts[0]) or parts[1] not in doc_ids or parts[0] in keys or parts[1] in mapped:
            raise ValueError(f'mapping line {n}: invalid, unknown or duplicate key/ID')
        keys[parts[0]] = parts[1]
        mapped.add(parts[1])
    if mapped != doc_ids:
        raise ValueError('mapping does not cover the canonical corpus')
    raw = receipt.read_bytes()
    rows = [json.loads(line) for line in raw.decode('utf-8').splitlines()]
    if len(rows) != len(query_ids) + 2 or not isinstance(rows[0], dict) or not isinstance(rows[-1], dict):
        raise ValueError('incomplete or malformed receipt')
    manifest, summary = rows[0], rows[-1]
    if (manifest.get('type') != 'manifest' or manifest.get('query_count') != len(query_ids)
        or manifest.get('query_sha256') != hashlib.sha256(query_raw).hexdigest()
        or not isinstance(manifest.get('limit'), int) or manifest['limit'] < 1
        or summary.get('type') != 'summary' or summary.get('queries') != len(query_ids) or summary.get('failures') != 0):
        raise ValueError('receipt manifest or summary does not match input')
    result = []
    for expected, row in zip(query_ids, rows[1:-1]):
        if not isinstance(row, dict) or row.get('type') != 'query' or row.get('id') != expected or row.get('status') != 'ok':
            raise ValueError(f'query {expected}: missing, out of order or failed')
        hits = row.get('results')
        if not isinstance(hits, list) or len(hits) > manifest['limit']:
            raise ValueError(f'query {expected}: invalid result list')
        seen = set()
        for rank, hit in enumerate(hits, 1):
            if not isinstance(hit, dict) or not isinstance(hit.get('key'), str) or hit['key'] not in keys:
                raise ValueError(f'query {expected}: unknown result key')
            did = keys[hit['key']]
            if did in seen:
                raise ValueError(f'query {expected}: duplicate result')
            seen.add(did)
            result.append(f'{expected}\t{did}\t{rank}\n')
    return ''.join(result)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('receipt', 'mapping', 'documents', 'queries', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    a = p.parse_args()
    try:
        output = convert(a.receipt, a.mapping, a.documents, a.queries)
        with a.out.open('x', encoding='utf-8') as dest:
            dest.write(output)
    except (ValueError, TypeError, OSError, UnicodeError) as error:
        p.exit(1, f'conversion failed: {error}\n')


if __name__ == '__main__':
    main()
