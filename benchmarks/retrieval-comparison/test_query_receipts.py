import hashlib
import http.client
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
import types
import unittest
import query_passes
from unittest import mock

HERE = Path(__file__).resolve().parent

class Response:
    status = 200
    def __init__(self, data): self.data = data
    def read(self): return json.dumps(self.data).encode()

class Connection:
    def __init__(self, *args, **kwargs): self.path = ''
    def request(self, method, path, **kwargs): self.path = path
    def getresponse(self):
        return Response({'version': '1.20.3'} if self.path == '/' else
                        {'result': {'points': [{'payload': {'canonical_id': 'd1'}}]}})
    def close(self): pass

class Collection:
    configuration = {'hnsw': {'ef_search': 100}}
    def count(self): return 1
    def query(self, **kwargs): return {'ids': [['d1']]}

class Client:
    def get_collection(self, *args, **kwargs): return Collection()
    def get_version(self): return '1.5.9'

class QueryReceipts(unittest.TestCase):
    def test_receipt_hashes_written_bytes_if_paths_change(self):
        original_write = query_passes.write_hashed_lines
        for adapter in ('qdrant_queries.py', 'chroma_queries.py'):
            with self.subTest(adapter=adapter), tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as tmp:
                root = Path(tmp)
                (root / 'docs').write_text('d1\n')
                (root / 'queries').write_text('q1\tquery\n')
                args = [adapter, '--documents', str(root/'docs'), '--queries', str(root/'queries'),
                        '--query-vectors', str(root/'vectors'), '--out', str(root/'run'),
                        '--receipt', str(root/'receipt'), '--collection', 'test', '--k', '1',
                        '--measured-passes', '2', '--all-results', str(root/'all')]
                vectors = types.ModuleType('exact_vectors')
                vectors.read_vectors = lambda path, queries: ({'q1': [1.0]}, 1, 'fixture')
                chroma = types.ModuleType('chromadb')
                chroma.__version__ = '1.5.9'
                chroma.HttpClient = lambda **kwargs: Client()
                written = {}
                def substitute(path, lines):
                    digest = original_write(path, lines)
                    written[path.name] = digest
                    path.write_bytes(b'replaced after write\n')
                    return digest
                with mock.patch.object(sys, 'argv', args), mock.patch.dict(sys.modules, {'exact_vectors': vectors, 'chromadb': chroma}), mock.patch.object(http.client, 'HTTPConnection', Connection), mock.patch.object(query_passes, 'write_hashed_lines', substitute):
                    runpy.run_path(str(HERE / adapter), run_name='__main__')
                receipt = json.loads((root/'receipt').read_text())
                self.assertEqual(receipt['run_sha256'], written['run'])
                self.assertEqual(receipt['all_results_sha256'], written['all'])
                self.assertNotEqual(receipt['run_sha256'], hashlib.sha256((root/'run').read_bytes()).hexdigest())
                self.assertNotEqual(receipt['all_results_sha256'], hashlib.sha256((root/'all').read_bytes()).hexdigest())

    def test_adapter_outputs_and_receipts(self):
        for adapter in ('qdrant_queries.py', 'chroma_queries.py'):
            with self.subTest(adapter=adapter), tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as tmp:
                root = Path(tmp)
                (root / 'docs').write_text('d1\n')
                (root / 'queries').write_text('q1\tquery\n')
                args = [adapter, '--documents', str(root/'docs'), '--queries', str(root/'queries'),
                        '--query-vectors', str(root/'vectors'), '--out', str(root/'run'),
                        '--receipt', str(root/'receipt'), '--collection', 'test', '--k', '1',
                        '--measured-passes', '2', '--all-results', str(root/'all')]
                vectors = types.ModuleType('exact_vectors')
                vectors.read_vectors = lambda path, queries: ({'q1': [1.0]}, 1, 'fixture')
                chroma = types.ModuleType('chromadb')
                chroma.__version__ = '1.5.9'
                chroma.HttpClient = lambda **kwargs: Client()
                with mock.patch.object(sys, 'argv', args), mock.patch.dict(sys.modules, {'exact_vectors': vectors, 'chromadb': chroma}), mock.patch.object(http.client, 'HTTPConnection', Connection):
                    runpy.run_path(str(HERE / adapter), run_name='__main__')
                receipt = json.loads((root/'receipt').read_text())
                self.assertEqual((root/'run').read_bytes(), b'q1\td1\t1\n')
                self.assertEqual(receipt['run_sha256'], hashlib.sha256((root/'run').read_bytes()).hexdigest())
                self.assertEqual(receipt['all_results_sha256'], hashlib.sha256((root/'all').read_bytes()).hexdigest())
                self.assertEqual(len((root/'all').read_text().splitlines()), 2)

if __name__ == '__main__': unittest.main()
