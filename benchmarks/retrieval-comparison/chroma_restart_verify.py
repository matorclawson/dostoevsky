#!/usr/bin/env python3
"""Read back and query an existing quiescent, dedicated Chroma HTTP collection."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import chromadb
from exact_vectors import read_vectors

p = argparse.ArgumentParser(description=__doc__)
for name in ('documents', 'queries', 'document-vectors', 'query-vectors', 'out', 'receipt'):
    p.add_argument('--' + name, type=Path, required=True)
p.add_argument('--port', type=int, default=18000)
p.add_argument('--readback-only', action='store_true')
a = p.parse_args()
docs = a.documents.read_text().splitlines()
queries = [line.split('\t', 1)[0] for line in a.queries.read_text().splitlines()]
if not docs or not queries or len(set(docs)) != len(docs) or len(set(queries)) != len(queries):
    raise ValueError('invalid IDs')
dv, dd, dh = read_vectors(a.document_vectors, docs)
qv, qd, qh = read_vectors(a.query_vectors, queries)
if dd != qd:
    raise ValueError('dimension mismatch')
with a.receipt.open('x') as receipt:
    result = {'status': 'failed', 'collection': 'scifact_benchmarks',
              'documents': len(docs), 'queries': len(queries), 'dimension': dd,
              'documents_sha256': hashlib.sha256(a.documents.read_bytes()).hexdigest(),
              'queries_sha256': hashlib.sha256(a.queries.read_bytes()).hexdigest(),
              'document_vectors_sha256': dh, 'query_vectors_sha256': qh}
    try:
        if chromadb.__version__ != '1.5.9':
            raise ValueError('unexpected client version')
        client = chromadb.HttpClient(host='127.0.0.1', port=a.port)
        collection = client.get_collection('scifact_benchmarks', embedding_function=None)
        result.update(version=chromadb.__version__, client_version=chromadb.__version__, server_version=client.get_version(),
                      configuration=collection.configuration, count=collection.count())
        if result['count'] != len(docs):
            raise ValueError('stored count differs')
        seen = set()
        for offset in range(0, len(docs), 256):
            page = collection.get(limit=256, offset=offset, include=['embeddings'])
            ids, embeddings = page['ids'], page['embeddings']
            if embeddings is None or len(ids) != len(embeddings) or not ids:
                raise ValueError('incomplete page')
            for key, vector in zip(ids, embeddings):
                if key not in dv or key in seen or len(vector) != dd:
                    raise ValueError('unknown, duplicate or malformed vector')
                if any(not math.isfinite(float(x)) or abs(float(x)-y) > 1e-5 for x,y in zip(vector,dv[key])):
                    raise ValueError(f'stored vector differs: {key}')
                seen.add(key)
        if seen != set(docs):
            raise ValueError('incomplete stored inventory')
        if not a.readback_only:
            rows = []
            for q in queries:
                response = collection.query(query_embeddings=[list(qv[q])], n_results=100, include=['distances'])
                ids = response['ids'][0]
                if len(ids) != 100 or len(set(ids)) != 100 or any(d not in dv for d in ids):
                    raise ValueError(f'{q}: invalid query result')
                rows.extend(f'{q}\t{d}\t{rank}\n' for rank,d in enumerate(ids, 1))
            with a.out.open('x') as out:
                out.writelines(rows)
            result['run_sha256'] = hashlib.sha256(a.out.read_bytes()).hexdigest()
        result.update(status='verified', tolerance=1e-5, queries_executed=0 if a.readback_only else len(queries),
                      boundary='restarted copy of stopped dedicated HTTP store; full vector readback')
    except Exception as error:
        result['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        json.dump(result, receipt, indent=2, allow_nan=False)
        receipt.write('\n')
