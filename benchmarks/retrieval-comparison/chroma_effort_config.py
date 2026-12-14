#!/usr/bin/env python3
"""Set or read back Chroma HNSW configuration without opening the vector index."""
import argparse
import json
from pathlib import Path
import chromadb

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--host', default='127.0.0.1')
p.add_argument('--port', type=int, default=8000)
p.add_argument('--collection', required=True)
p.add_argument('--ef-search', type=int, choices=(50, 100, 200), required=True)
p.add_argument('--set', action='store_true')
p.add_argument('--receipt', type=Path, required=True)
a = p.parse_args()
with a.receipt.open('x', encoding='utf-8') as out:
    result = {'status': 'failed', 'requested_ef_search': a.ef_search, 'set': a.set}
    try:
        if chromadb.__version__ != '1.5.9':
            raise ValueError('unexpected client version')
        client = chromadb.HttpClient(host=a.host, port=a.port)
        result['client_version'] = chromadb.__version__
        result['server_version'] = client.get_version()
        if result['server_version'] != '1.0.0':
            raise ValueError('unexpected server version')
        collection = client.get_collection(a.collection, embedding_function=None)
        if a.set:
            collection.modify(configuration={'hnsw': {'ef_search': a.ef_search}})
            collection = client.get_collection(a.collection, embedding_function=None)
        result['configuration'] = collection.configuration
        if collection.configuration.get('hnsw', {}).get('ef_search') != a.ef_search:
            raise ValueError('configuration readback differs from request')
        result['status'] = 'verified'
    except Exception as error:
        result['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        json.dump(result, out, indent=2, allow_nan=False)
        out.write('\n')
