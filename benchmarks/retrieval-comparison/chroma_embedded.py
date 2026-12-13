#!/usr/bin/env python3
"""Ingest, verify and query vectors in a fresh embedded or dedicated HTTP Chroma collection."""
import argparse
import hashlib
import json
import math
import time
from pathlib import Path

from exact_vectors import read_vectors

VERSION = '1.5.9'


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'document-vectors', 'query-vectors', 'out', 'receipt'):
        p.add_argument('--' + name, type=Path, required=True)
    target = p.add_mutually_exclusive_group(required=True)
    target.add_argument('--database', type=Path)
    target.add_argument('--host')
    p.add_argument('--port', type=int, default=8000)
    p.add_argument('--collection', default='benchmark_vectors')
    p.add_argument('--k', type=int, default=100)
    p.add_argument('--batch-size', type=int, default=256)
    a = p.parse_args()
    try:
        docs_raw, queries_raw = a.documents.read_bytes(), a.queries.read_bytes()
        docs = docs_raw.decode('utf-8').splitlines()
        queries = [line.split('\t', 1)[0] for line in queries_raw.decode('utf-8').splitlines()]
        if not docs or not queries or any(not x or '\t' in x for x in docs + queries) or len(set(docs)) != len(docs) or len(set(queries)) != len(queries):
            raise ValueError('empty, duplicate or invalid canonical IDs')
        if not 1 <= a.k <= len(docs) or a.batch_size < 1:
            raise ValueError('invalid k or batch size')
        dv, dd, dh = read_vectors(a.document_vectors, docs)
        qv, qd, qh = read_vectors(a.query_vectors, queries)
        if dd != qd:
            raise ValueError('document and query dimensions differ')
        if a.out.exists() or (a.database is not None and a.database.exists()):
            raise ValueError('output and embedded database must not already exist')
        if not 1 <= a.port <= 65535:
            raise ValueError('invalid port')
        with a.receipt.open('x', encoding='utf-8') as receipt:
            result = {'status': 'failed', 'version_expected': VERSION, 'collection': a.collection,
                      'documents_sha256': hashlib.sha256(docs_raw).hexdigest(),
                      'queries_sha256': hashlib.sha256(queries_raw).hexdigest(),
                      'document_vectors_sha256': dh, 'query_vectors_sha256': qh,
                      'dimension': dd, 'count': len(docs), 'k': a.k}
            try:
                import chromadb
                result['version'] = chromadb.__version__
                if chromadb.__version__ != VERSION:
                    raise ValueError(f'expected Chroma {VERSION}, got {chromadb.__version__}')
                if a.database is not None:
                    a.database.mkdir()
                    client = chromadb.PersistentClient(path=str(a.database))
                    boundary = 'embedded persistent Chroma'
                else:
                    client = chromadb.HttpClient(host=a.host, port=a.port)
                    result['server_version'] = client.get_version()
                    # The 1.5.9 Rust frontend hardcodes this response; it is not a server identity check.
                    if result['server_version'] != '1.0.0':
                        raise ValueError(f'unexpected server version response: {result["server_version"]}')
                    result['server_identity'] = 'not established by version endpoint; verify launch artifact separately'
                    result.update(host=a.host, port=a.port)
                    boundary = 'persistent HTTP Chroma client and dedicated server'
                collection = client.create_collection(name=a.collection, configuration={'hnsw': {'space': 'cosine'}}, embedding_function=None)
                for start in range(0, len(docs), a.batch_size):
                    batch = docs[start:start + a.batch_size]
                    collection.add(ids=batch, embeddings=[list(dv[d]) for d in batch])
                if collection.count() != len(docs):
                    raise ValueError('stored count differs')
                seen = set()
                for offset in range(0, len(docs), a.batch_size):
                    page = collection.get(limit=a.batch_size, offset=offset, include=['embeddings'])
                    ids, embeddings = page['ids'], page['embeddings']
                    if embeddings is None or len(ids) != len(embeddings) or not ids:
                        raise ValueError('incomplete stored page')
                    for key, vector in zip(ids, embeddings):
                        if key not in dv or key in seen or len(vector) != dd:
                            raise ValueError('unknown, duplicate or malformed stored vector')
                        if any(not math.isfinite(float(x)) or abs(float(x) - y) > 1e-5 for x, y in zip(vector, dv[key])):
                            raise ValueError(f'stored vector differs: {key}')
                        seen.add(key)
                if seen != set(docs):
                    raise ValueError('stored inventory incomplete')
                def snapshot():
                    refreshed = client.get_collection(name=a.collection, embedding_function=None)
                    state = {'configuration': refreshed.configuration, 'count': refreshed.count()}
                    try:
                        state['indexing_status'] = refreshed.get_indexing_status()
                    except Exception as error:
                        state['indexing_status_error'] = f'{type(error).__name__}: {error}'
                    return state
                result['collection_before_queries'] = snapshot()
                rows, timings = [], []
                for q in queries:
                    start = time.monotonic_ns()
                    response = collection.query(query_embeddings=[list(qv[q])], n_results=a.k, include=['distances'])
                    elapsed = time.monotonic_ns() - start
                    ids = response['ids'][0]
                    if len(ids) != a.k or len(set(ids)) != a.k or any(d not in dv for d in ids):
                        raise ValueError(f'{q}: incomplete, duplicate or unknown results')
                    rows.extend(f'{q}\t{d}\t{rank}\n' for rank, d in enumerate(ids, 1))
                    timings.append({'id': q, 'elapsed_ns': elapsed})
                result['collection_after_queries'] = snapshot()
                with a.out.open('x', encoding='utf-8') as out:
                    out.writelines(rows)
                result.update(status='verified', timings=timings, run_sha256=hashlib.sha256(a.out.read_bytes()).hexdigest(),
                              boundary=boundary + '; normalized vectors; full readback; sequential queries', tolerance=1e-5)
            except Exception as error:
                result['error'] = f'{type(error).__name__}: {error}'
                raise
            finally:
                json.dump(result, receipt, indent=2, allow_nan=False)
                receipt.write('\n')
    except Exception as error:
        p.exit(1, f'Chroma adapter failed: {error}\n')


if __name__ == '__main__':
    main()
