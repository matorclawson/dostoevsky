import json
import os
import runpy
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


class BaselineTraversalTests(unittest.TestCase):
    def test_unreadable_subdirectory_cannot_verify_partial_inventory(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            root = base / 'baseline'
            hidden = root / 'unreadable'
            hidden.mkdir(parents=True)
            (hidden / 'data').write_text('omitted data')
            inventory = base / 'inventory.json'
            inventory.write_text(json.dumps({'inventory': [{'path': 'unreadable', 'type': 'directory'}]}))
            receipt = base / 'receipt.json'
            real_scandir = os.scandir

            def scandir(path):
                if os.fspath(path) == os.fspath(hidden):
                    raise PermissionError('injected traversal failure')
                return real_scandir(path)

            script = Path(__file__).with_name('verify_baseline_inventory.py')
            argv = [str(script), '--root', str(root), '--inventory', str(inventory), '--receipt', str(receipt)]
            with mock.patch.object(sys, 'argv', argv), mock.patch('os.scandir', side_effect=scandir):
                with self.assertRaises(PermissionError):
                    runpy.run_path(str(script), run_name='__main__')
            self.assertEqual(json.loads(receipt.read_text())['status'], 'failed')


if __name__ == '__main__':
    unittest.main()
