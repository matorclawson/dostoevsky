#!/usr/bin/env python3
"""Query an existing Chroma HTTP collection; emit ranked TSV and per-query receipt."""
import argparse
import hashlib
import json
import time
from pathlib import Path
import chromadb
from exact_vectors import read_vectors
from query_passes import run_passes

p = argparse.ArgumentParser(description=__doc__)
for name in ('documents', 'queries', 'query-vectors', 'out', 'receipt'):
    p.add_argument('--' + name, type=Path, required=True)
p.add_argument('--host', default='127.0.0.1')
p.add_argument('--port', type=int, default=8000)
p.add_argument('--collection', required=True)
p.add_argument('--k', type=int, default=100)
group = p.add_mutually_exclusive_group()
group.add_argument('--ef-search', type=int, choices=(50, 100, 200), default=None)
group.add_argument('--expect-ef-search', type=int, choices=(50, 100, 200), default=None)
p.add_argument('--warmup-passes', type=int, default=0)
p.add_argument('--measured-passes', type=int, default=1)
p.add_argument('--all-results', type=Path)
a = p.parse_args()
with a.receipt.open('x', encoding='utf-8') as receipt:
    result = {'status': 'failed', 'collection': a.collection, 'host': a.host, 'port': a.port, 'k': a.k}
    try:
        dr = a.documents.read_bytes()
        qr = a.queries.read_bytes()
        docs = dr.decode('utf-8').splitlines()
        queries = [line.split('\t', 1)[0] for line in qr.decode('utf-8').splitlines()]
        if not docs or not queries or any(not x for x in docs + queries) or len(set(docs)) != len(docs) or len(set(queries)) != len(queries):
            raise ValueError('empty or duplicate IDs')
        if not 1 <= a.k <= len(docs) or not 0 <= a.warmup_passes <= 10 or not 1 <= a.measured_passes <= 100 or (a.measured_passes > 1 and a.all_results is None):
            raise ValueError('invalid k')
        doc_set = set(docs)
        qv, dim, digest = read_vectors(a.query_vectors, queries)
        if chromadb.__version__ != '1.5.9':
            raise ValueError('unexpected client version')
        client = chromadb.HttpClient(host=a.host, port=a.port)
        collection = client.get_collection(a.collection, embedding_function=None)
        result['requested_ef_search'] = a.ef_search
        if a.ef_search is not None:
            collection.modify(configuration={'hnsw': {'ef_search': a.ef_search}})
            collection = client.get_collection(a.collection, embedding_function=None)
            if collection.configuration.get('hnsw', {}).get('ef_search') != a.ef_search:
                raise ValueError('readback ef_search differs from request')
        if a.expect_ef_search is not None and collection.configuration.get('hnsw', {}).get('ef_search') != a.expect_ef_search:
            raise ValueError('preconfigured ef_search differs from expectation')
        result['expected_ef_search'] = a.expect_ef_search
        if collection.count() != len(docs):
            raise ValueError('collection count differs')
        result.update(client_version=chromadb.__version__, server_version=client.get_version(),
                      configuration=collection.configuration, dimension=dim,
                      documents_sha256=hashlib.sha256(dr).hexdigest(), queries_sha256=hashlib.sha256(qr).hexdigest(),
                      query_vectors_sha256=digest)
        def fetch(q):
            return collection.query(query_embeddings=[list(qv[q])], n_results=a.k, include=['distances'])
        def extract(response):
            return response['ids'][0]
        rows, timings, all_results, window_start_ns, window_end_ns = run_passes(
            queries, docs, a.k, a.warmup_passes, a.measured_passes, fetch, extract)
        all_results_hash = None
        if a.all_results is not None:
            with a.all_results.open('x', encoding='utf-8') as out:
                for item in all_results:
                    out.write(json.dumps(item, separators=(',', ':')) + '\n')
            all_results_hash = hashlib.sha256(a.all_results.read_bytes()).hexdigest()
        with a.out.open('x', encoding='utf-8') as out:
            out.writelines(rows)
        result.update(status='verified', query_count=len(queries), warmup_passes=a.warmup_passes, measured_passes=a.measured_passes,
                      total_measured_queries=len(timings), all_results_sha256=all_results_hash, timings=timings,
                      query_window_monotonic_ns={'start': window_start_ns, 'end': window_end_ns},
                      run_sha256=hashlib.sha256(a.out.read_bytes()).hexdigest(),
                      boundary='sequential persistent HTTP; normalized precomputed vectors; request and client response decoding timed; ID extraction, validation and accumulation outside per-query timing',
                      response_payload='IDs and distances requested; Chroma client response envelope')
    except Exception as error:
        result['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        json.dump(result, receipt, indent=2, allow_nan=False)
        receipt.write('\n')
