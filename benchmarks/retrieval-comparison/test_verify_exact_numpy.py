#!/usr/bin/env python3
"""Exercise the verifier's ranking and digest snapshot boundary."""
import hashlib
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest import mock


class ExactSnapshotTest(unittest.TestCase):
    def test_digest_describes_checked_ranking_after_path_replacement(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            docs = [f'd{i:03}' for i in range(101)]
            (root / 'docs').write_text('\n'.join(docs) + '\n')
            (root / 'queries').write_text('q\tquery\n')
            (root / 'dv').write_text(''.join(json.dumps({'id': doc, 'vector': [1, i / 1000]}) + '\n' for i, doc in enumerate(docs)))
            (root / 'qv').write_text(json.dumps({'id': 'q', 'vector': [1, 0]}) + '\n')
            exact = root / 'exact'
            original = ''.join(f'q\t{doc}\t{i + 1}\n' for i, doc in enumerate(docs[:100])).encode()
            exact.write_bytes(original)
            real_read = Path.read_bytes
            real_read_text = Path.read_text
            reads = []

            def replace_after_read(path):
                data = real_read(path)
                if path == exact:
                    reads.append(path)
                    exact.write_bytes(b'replaced after snapshot\n')
                return data

            def replace_after_text_read(path, *args, **kwargs):
                data = real_read_text(path, *args, **kwargs)
                if path == exact:
                    reads.append(path)
                    exact.write_bytes(b'replaced after snapshot\n')
                return data

            args = ['verify_exact_numpy.py', '--documents', str(root / 'docs'), '--queries', str(root / 'queries'),
                    '--document-vectors', str(root / 'dv'), '--query-vectors', str(root / 'qv'),
                    '--exact', str(exact), '--out', str(root / 'out')]
            with mock.patch.object(sys, 'argv', args), mock.patch.object(Path, 'read_bytes', replace_after_read), \
                 mock.patch.object(Path, 'read_text', replace_after_text_read):
                runpy.run_path(str(Path(__file__).with_name('verify_exact_numpy.py')), run_name='__main__')
            receipt = json.loads((root / 'out').read_text())
            self.assertEqual(len(reads), 1)
            self.assertEqual(receipt['status'], 'verified')
            self.assertEqual(receipt['exact_sha256'], hashlib.sha256(original).hexdigest())
            self.assertNotEqual(receipt['exact_sha256'], hashlib.sha256(exact.read_bytes()).hexdigest())


if __name__ == '__main__':
    unittest.main()
