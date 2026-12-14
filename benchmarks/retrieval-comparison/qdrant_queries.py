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
from query_passes import run_passes

VERSION = '1.20.3'


def request(conn, method, path, body=None):
    data = None if body is None else json.dumps(body, allow_nan=False).encode()
    conn.request(method, path, body=data, headers={'Content-Type': 'application/json'})
    response = conn.getresponse()
    raw = response.read()
    if response.status != 200:
        raise ValueError(f'HTTP {response.status}: {raw[:1000].decode("utf-8", "replace")}')
    return json.loads(raw)


def query_body(vector, k, hnsw_ef):
    body = {'query': vector, 'limit': k, 'with_payload': ['canonical_id'], 'with_vector': False}
    if hnsw_ef is not None:
        if hnsw_ef not in (50, 100, 200):
            raise ValueError('hnsw_ef must be 50, 100 or 200')
        body['params'] = {'hnsw_ef': hnsw_ef}
    return body


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'query-vectors', 'out', 'receipt'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--host', default='127.0.0.1'); p.add_argument('--port', type=int, default=6333)
    p.add_argument('--collection', required=True); p.add_argument('--k', type=int, default=100)
    p.add_argument('--timeout', type=float, default=30)
    p.add_argument('--hnsw-ef', type=int, choices=(50, 100, 200), default=None)
    p.add_argument('--warmup-passes', type=int, default=0)
    p.add_argument('--measured-passes', type=int, default=1)
    p.add_argument('--all-results', type=Path)
    a = p.parse_args()
    conn = None
    try:
        dr = a.documents.read_bytes(); qr = a.queries.read_bytes()
        docs = dr.decode('utf-8').splitlines()
        queries = [line.split('\t', 1)[0] for line in qr.decode('utf-8').splitlines()]
        if not docs or not queries or any(not x for x in docs + queries) or len(set(docs)) != len(docs) or len(set(queries)) != len(queries):
            raise ValueError('empty or duplicate canonical IDs')
        if not 1 <= a.k <= len(docs) or a.timeout <= 0 or not 0 <= a.warmup_passes <= 10 or not 1 <= a.measured_passes <= 100 or (a.measured_passes > 1 and a.all_results is None):
            raise ValueError('invalid k or timeout')
        doc_set = set(docs)
        vectors, dim, vh = read_vectors(a.query_vectors, queries)
        conn = http.client.HTTPConnection(a.host, a.port, timeout=a.timeout)
        server = request(conn, 'GET', '/')
        if server.get('version') != VERSION:
            raise ValueError(f'expected Qdrant {VERSION}, got {server.get("version")}')
        def fetch(q):
            return request(conn, 'POST', '/collections/' + quote(a.collection, safe='') + '/points/query',
                             query_body(vectors[q], a.k, a.hnsw_ef))
        def extract(response):
            return [point['payload']['canonical_id'] for point in response['result']['points']]
        rows, timings, all_results, window_start_ns, window_end_ns = run_passes(
            queries, docs, a.k, a.warmup_passes, a.measured_passes, fetch, extract)
        all_results_hash = None
        if a.all_results is not None:
            with a.all_results.open('x', encoding='utf-8') as out:
                for item in all_results:
                    out.write(json.dumps(item, separators=(',', ':')) + '\n')
            all_results_hash = hashlib.sha256(a.all_results.read_bytes()).hexdigest()
        with a.out.open('x', encoding='utf-8') as out: out.writelines(rows)
        receipt = {'server': server, 'collection': a.collection, 'host': a.host, 'port': a.port,
                   'k': a.k, 'requested_hnsw_ef': a.hnsw_ef, 'dimension': dim, 'query_count': len(queries), 'warmup_passes': a.warmup_passes, 'measured_passes': a.measured_passes,
                   'total_measured_queries': len(timings), 'all_results_sha256': all_results_hash, 'timings': timings,
                   'query_window_monotonic_ns': {'start': window_start_ns, 'end': window_end_ns},
                   'query_vectors_sha256': vh, 'documents_sha256': hashlib.sha256(dr).hexdigest(),
                   'queries_sha256': hashlib.sha256(qr).hexdigest(), 'run_sha256': hashlib.sha256(a.out.read_bytes()).hexdigest(),
                   'boundary': 'sequential persistent HTTP; normalized precomputed vectors; request and client response decoding timed; ID extraction, validation and accumulation outside per-query timing',
                   'response_payload': 'canonical ID payload and score; Qdrant point IDs and response envelope also returned'}
        with a.receipt.open('x', encoding='utf-8') as out:
            json.dump(receipt, out, indent=2, allow_nan=False); out.write('\n')
    except (ValueError, OSError, UnicodeError, KeyError, TypeError, http.client.HTTPException) as error:
        p.exit(1, f'Qdrant query failed: {error}\n')
    finally:
        if conn: conn.close()


if __name__ == '__main__': main()
