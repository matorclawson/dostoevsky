import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class CanonicalInputTests(unittest.TestCase):
    def test_canonical_inputs_are_required(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            docs, queries, exact, ann, out = (root / n for n in ('docs', 'queries', 'exact', 'ann', 'out'))
            exact.write_text('q1\td1\t1\n', encoding='utf-8')
            ann.write_text('q1\td1\t1\n', encoding='utf-8')
            command = [sys.executable, str(Path(__file__).with_name('ann_recall.py')),
                       '--documents', str(docs), '--queries', str(queries),
                       '--exact', str(exact), '--ann', str(ann), '--out', str(out), '--k', '1']
            for documents, query in (('d 1\n', 'q1\ttext\n'), ('d1\n', 'q1\n'),
                                     ('d1\n', 'q1\t  \n'), ('d1\n', 'q 1\ttext\n')):
                with self.subTest(documents=documents, query=query):
                    docs.write_text(documents, encoding='utf-8')
                    queries.write_text(query, encoding='utf-8')
                    self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)
                    self.assertFalse(out.exists())
            docs.write_text('d1\n', encoding='utf-8')
            queries.write_text('q1\ttext\n', encoding='utf-8')
            result = subprocess.run(command, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(out.read_text())['mean'], 1.0)


if __name__ == '__main__':
    unittest.main()
