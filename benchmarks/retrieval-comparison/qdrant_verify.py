#!/usr/bin/env python3
"""Verify every point in a quiescent dedicated Qdrant collection without modifying it."""
import argparse
import hashlib
import http.client
import json
import uuid
from pathlib import Path
from urllib.parse import quote
from exact_vectors import read_vectors
from qdrant_ingest import verify_points
from qdrant_queries import request, VERSION

p = argparse.ArgumentParser(description=__doc__)
for name in ('documents', 'document-vectors', 'receipt'):
    p.add_argument('--' + name, type=Path, required=True)
p.add_argument('--collection', required=True)
p.add_argument('--host', default='127.0.0.1')
p.add_argument('--port', type=int, default=6333)
p.add_argument('--batch-size', type=int, default=256)
a = p.parse_args()
conn = None
try:
    raw = a.documents.read_bytes()
    docs = raw.decode('utf-8').splitlines()
    if not docs or any(not d for d in docs) or len(set(docs)) != len(docs) or a.batch_size < 1:
        raise ValueError('invalid IDs or batch size')
    vectors, dim, digest = read_vectors(a.document_vectors, docs)
    ids = {d: str(uuid.uuid5(uuid.NAMESPACE_URL, 'dostoevsky-benchmark:' + d)) for d in docs}
    if len(set(ids.values())) != len(ids):
        raise ValueError('point ID collision')
    with a.receipt.open('x', encoding='utf-8') as receipt:
        result = {'status': 'failed', 'collection': a.collection, 'documents_sha256': hashlib.sha256(raw).hexdigest(),
                  'document_vectors_sha256': digest, 'count': len(docs), 'dimension': dim}
        try:
            conn = http.client.HTTPConnection(a.host, a.port, timeout=30)
            server = request(conn, 'GET', '/')
            if server.get('version') != VERSION:
                raise ValueError('unexpected server version')
            base = '/collections/' + quote(a.collection, safe='')
            state = request(conn, 'GET', base)['result']
            result.update(server=server, state_before=state)
            verify_points(conn, base, docs, ids, vectors, dim, a.batch_size)
            result.update(status='verified', tolerance=1e-5,
                          boundary='quiescent dedicated collection; full ID and vector scroll')
        except Exception as error:
            result['error'] = f'{type(error).__name__}: {error}'
            raise
        finally:
            json.dump(result, receipt, indent=2, allow_nan=False)
            receipt.write('\n')
except Exception as error:
    p.exit(1, f'Qdrant verification failed: {error}\n')
finally:
    if conn:
        conn.close()
