import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class CanonicalInputTests(unittest.TestCase):
    def test_invalid_canonical_inputs_cannot_produce_a_ranking(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            docs, queries, dv, qv, out, receipt = (root / name for name in
                ('docs', 'queries', 'dv', 'qv', 'out', 'receipt'))
            dv.write_text(json.dumps({'id': 'd1', 'vector': [1, 0]}) + '\n')
            qv.write_text(json.dumps({'id': 'q1', 'vector': [1, 0]}) + '\n')
            command = [sys.executable, str(Path(__file__).with_name('exact_vectors.py')),
                       '--documents', str(docs), '--queries', str(queries),
                       '--document-vectors', str(dv), '--query-vectors', str(qv),
                       '--out', str(out), '--receipt', str(receipt), '--k', '1']
            for documents, query in (('d 1\n', 'q1\ttext\n'), ('d1\n', 'q1\n'),
                                     ('d1\n', 'q1\t  \n'), ('d1\n', 'q 1\ttext\n')):
                with self.subTest(documents=documents, query=query):
                    docs.write_text(documents)
                    queries.write_text(query)
                    dv.write_text(json.dumps({'id': documents.strip(), 'vector': [1, 0]}) + '\n')
                    qv.write_text(json.dumps({'id': query.split('\t', 1)[0].strip(), 'vector': [1, 0]}) + '\n')
                    self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)
                    self.assertFalse(out.exists())
                    self.assertFalse(receipt.exists())
            docs.write_text('d1\n')
            queries.write_text('q1\ttext\n')
            dv.write_text(json.dumps({'id': 'd1', 'vector': [1, 0]}) + '\n')
            qv.write_text(json.dumps({'id': 'q1', 'vector': [1, 0]}) + '\n')
            result = subprocess.run(command, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(out.read_text(), 'q1\td1\t1\n')
            self.assertEqual(json.loads(receipt.read_text())['query_count'], 1)


if __name__ == '__main__':
    unittest.main()
