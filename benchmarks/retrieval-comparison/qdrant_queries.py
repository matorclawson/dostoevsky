#!/usr/bin/env python3
"""Query a preloaded Qdrant 1.20.3 collection; emit canonical ranked TSV and receipt."""
import argparse
import hashlib
import http.client
import json
import time
from pathlib import Path
from urllib.parse import quote
from exact_vectors import read_vectors

VERSION = '1.20.3'


def request(conn, method, path, body=None):
    data = None if body is None else json.dumps(body, allow_nan=False).encode()
    conn.request(method, path, body=data, headers={'Content-Type': 'application/json'})
    response = conn.getresponse()
    raw = response.read()
    if response.status != 200:
        raise ValueError(f'HTTP {response.status}: {raw[:1000].decode("utf-8", "replace")}')
    return json.loads(raw)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'query-vectors', 'out', 'receipt'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--host', default='127.0.0.1'); p.add_argument('--port', type=int, default=6333)
    p.add_argument('--collection', required=True); p.add_argument('--k', type=int, default=100)
    p.add_argument('--timeout', type=float, default=30)
    p.add_argument('--warmup-passes', type=int, default=0)
    a = p.parse_args()
    conn = None
    try:
        dr = a.documents.read_bytes(); qr = a.queries.read_bytes()
        docs = dr.decode('utf-8').splitlines()
        queries = [line.split('\t', 1)[0] for line in qr.decode('utf-8').splitlines()]
        if not docs or not queries or any(not x for x in docs + queries) or len(set(docs)) != len(docs) or len(set(queries)) != len(queries):
            raise ValueError('empty or duplicate canonical IDs')
        if not 1 <= a.k <= len(docs) or a.timeout <= 0 or not 0 <= a.warmup_passes <= 10:
            raise ValueError('invalid k or timeout')
        doc_set = set(docs)
        vectors, dim, vh = read_vectors(a.query_vectors, queries)
        conn = http.client.HTTPConnection(a.host, a.port, timeout=a.timeout)
        server = request(conn, 'GET', '/')
        if server.get('version') != VERSION:
            raise ValueError(f'expected Qdrant {VERSION}, got {server.get("version")}')
        def fetch(q):
            result = request(conn, 'POST', '/collections/' + quote(a.collection, safe='') + '/points/query',
                             {'query': vectors[q], 'limit': a.k, 'with_payload': ['canonical_id'], 'with_vector': False})
            return [point['payload']['canonical_id'] for point in result['result']['points']]
        for _ in range(a.warmup_passes):
            for q in queries:
                ids = fetch(q)
                if len(ids) != a.k or len(set(ids)) != a.k or any(d not in doc_set for d in ids):
                    raise ValueError(f'{q}: invalid warm-up results')
        rows = []; timings = []
        window_start_ns = time.monotonic_ns()
        for q in queries:
            start = time.monotonic_ns()
            ids = fetch(q)
            elapsed = time.monotonic_ns() - start
            if len(ids) != a.k or len(set(ids)) != a.k or any(d not in doc_set for d in ids):
                raise ValueError(f'{q}: incomplete, duplicate or unknown results')
            rows.extend(f'{q}\t{d}\t{i}\n' for i, d in enumerate(ids, 1))
            timings.append({'id': q, 'elapsed_ns': elapsed})
        window_end_ns = time.monotonic_ns()
        with a.out.open('x', encoding='utf-8') as out: out.writelines(rows)
        receipt = {'server': server, 'collection': a.collection, 'host': a.host, 'port': a.port,
                   'k': a.k, 'dimension': dim, 'query_count': len(queries), 'warmup_passes': a.warmup_passes, 'timings': timings,
                   'query_window_monotonic_ns': {'start': window_start_ns, 'end': window_end_ns},
                   'query_vectors_sha256': vh, 'documents_sha256': hashlib.sha256(dr).hexdigest(),
                   'queries_sha256': hashlib.sha256(qr).hexdigest(), 'run_sha256': hashlib.sha256(a.out.read_bytes()).hexdigest(),
                   'boundary': 'sequential persistent HTTP; normalized precomputed query vectors; request and response included'}
        with a.receipt.open('x', encoding='utf-8') as out:
            json.dump(receipt, out, indent=2, allow_nan=False); out.write('\n')
    except (ValueError, OSError, UnicodeError, KeyError, TypeError, http.client.HTTPException) as error:
        p.exit(1, f'Qdrant query failed: {error}\n')
    finally:
        if conn: conn.close()


if __name__ == '__main__': main()
