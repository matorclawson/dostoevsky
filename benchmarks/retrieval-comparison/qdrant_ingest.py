#!/usr/bin/env python3
"""Create a fresh Qdrant collection, ingest canonical vectors, and verify every point."""
import argparse
import hashlib
import http.client
import json
import math
import uuid
from pathlib import Path
from urllib.parse import quote
from exact_vectors import read_vectors
from qdrant_queries import request, VERSION


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'document-vectors', 'receipt'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--collection', required=True)
    p.add_argument('--host', default='127.0.0.1')
    p.add_argument('--port', type=int, default=6333)
    p.add_argument('--batch-size', type=int, default=256)
    p.add_argument('--timeout', type=float, default=30)
    a = p.parse_args()
    conn = None
    try:
        raw = a.documents.read_bytes()
        docs = raw.decode('utf-8').splitlines()
        if not docs or any(not d for d in docs) or len(set(docs)) != len(docs):
            raise ValueError('empty or duplicate canonical document IDs')
        if a.batch_size < 1 or not math.isfinite(a.timeout) or a.timeout <= 0:
            raise ValueError('invalid batch size or timeout')
        vectors, dim, digest = read_vectors(a.document_vectors, docs)
        # Exclusive reservation before any remote mutation; failed runs retain a failure receipt.
        with a.receipt.open('x', encoding='utf-8') as receipt:
            result = {'status': 'failed', 'collection': a.collection, 'host': a.host,
                      'port': a.port, 'documents_sha256': hashlib.sha256(raw).hexdigest(),
                      'document_vectors_sha256': digest, 'count': len(docs), 'dimension': dim}
            try:
                conn = http.client.HTTPConnection(a.host, a.port, timeout=a.timeout)
                server = request(conn, 'GET', '/')
                if server.get('version') != VERSION:
                    raise ValueError(f'expected Qdrant {VERSION}, got {server.get("version")}')
                result['server'] = server
                base = '/collections/' + quote(a.collection, safe='')
                existing = request(conn, 'GET', '/collections')['result']['collections']
                if any(item['name'] == a.collection for item in existing):
                    raise ValueError('collection already exists; choose a fresh name')
                created = request(conn, 'PUT', base, {'vectors': {'size': dim, 'distance': 'Cosine'}})
                if created.get('result') is not True:
                    raise ValueError('collection creation was not confirmed')
                ids = {d: str(uuid.uuid5(uuid.NAMESPACE_URL, 'dostoevsky-benchmark:' + d)) for d in docs}
                if len(set(ids.values())) != len(ids):
                    raise ValueError('point ID collision')
                for start in range(0, len(docs), a.batch_size):
                    batch = docs[start:start + a.batch_size]
                    response = request(conn, 'PUT', base + '/points?wait=true', {'points': [
                        {'id': ids[d], 'vector': vectors[d], 'payload': {'canonical_id': d}} for d in batch]})
                    if response['result']['status'] != 'completed':
                        raise ValueError('upsert did not complete')
                seen = set()
                offset = None
                while True:
                    body = {'limit': a.batch_size, 'with_payload': True, 'with_vector': True}
                    if offset is not None: body['offset'] = offset
                    page = request(conn, 'POST', base + '/points/scroll', body)['result']
                    for point in page['points']:
                        d = point['payload']['canonical_id']
                        vec = point['vector']
                        if d not in ids or d in seen or point['id'] != ids[d] or not isinstance(vec, list) or len(vec) != dim:
                            raise ValueError('unknown, duplicate, misidentified or malformed stored point')
                        if any(isinstance(x, bool) or not isinstance(x, (int, float)) or not math.isfinite(x) or abs(x-y) > 1e-5 for x, y in zip(vec, vectors[d])):
                            raise ValueError(f'stored vector differs: {d}')
                        seen.add(d)
                    next_offset = page['next_page_offset']
                    if next_offset is None: break
                    if next_offset == offset or not page['points']:
                        raise ValueError('non-advancing scroll')
                    offset = next_offset
                if seen != set(docs): raise ValueError('stored inventory is incomplete')
                result.update(status='verified', tolerance=1e-5,
                              boundary='fresh dedicated quiescent collection; normalized vectors; full scroll')
            except Exception as error:
                result['error'] = str(error)
                raise
            finally:
                json.dump(result, receipt, indent=2, allow_nan=False)
                receipt.write('\n')
    except (ValueError, OSError, UnicodeError, KeyError, TypeError, OverflowError, http.client.HTTPException) as error:
        p.exit(1, f'Qdrant ingest failed: {error}\n')
    finally:
        if conn: conn.close()


if __name__ == '__main__': main()
