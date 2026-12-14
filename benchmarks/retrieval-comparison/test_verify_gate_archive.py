import hashlib
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest import mock


class GateArchiveTests(unittest.TestCase):
    def test_unreadable_subtree_cannot_pass_partial_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'archive'
            child = root / 'hidden'
            child.mkdir(parents=True)
            (child / 'omitted').write_bytes(b'not listed')
            (root / '.zeo-ready').write_bytes(b'')
            tree = b'd ./hidden\n'
            (root / '.zeo-archive.tree').write_bytes(tree)
            manifest = (hashlib.sha256(tree).hexdigest() + '  ./.zeo-archive.tree\n').encode()
            (root / '.zeo-archive.sha256').write_bytes(manifest)
            script = Path(__file__).with_name('verify_gate_archive.py')
            argv = [str(script), str(root), hashlib.sha256(manifest).hexdigest()]
            original = os.scandir

            def scan(path):
                if os.fspath(path) == os.fspath(child):
                    raise PermissionError('injected traversal failure')
                return original(path)

            with mock.patch.object(sys, 'argv', argv), mock.patch('os.scandir', side_effect=scan):
                with self.assertRaises(PermissionError):
                    runpy.run_path(str(script), run_name='__main__')


if __name__ == '__main__':
    unittest.main()
