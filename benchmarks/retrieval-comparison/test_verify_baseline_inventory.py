import json
import hashlib
import os
import runpy
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


class BaselineTraversalTests(unittest.TestCase):
    def test_symlink_substitution_before_open_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            root = base / 'baseline'
            root.mkdir()
            data = root / 'data'
            data.write_bytes(b'original')
            inventory = base / 'inventory.json'
            inventory.write_text(json.dumps({'inventory': [{'path': 'data', 'type': 'file',
                'size': 8, 'sha256': hashlib.sha256(b'original').hexdigest()}]}))
            receipt = base / 'receipt.json'
            script = Path(__file__).with_name('verify_baseline_inventory.py')
            argv = [str(script), '--root', str(root), '--inventory', str(inventory), '--receipt', str(receipt)]
            real_open = os.open

            def replace_before_open(path, flags, *args, **kwargs):
                if path == data:
                    data.rename(base / 'original')
                    data.symlink_to(base / 'original')
                return real_open(path, flags, *args, **kwargs)

            with mock.patch.object(sys, 'argv', argv), mock.patch('os.open', side_effect=replace_before_open):
                with self.assertRaises(OSError):
                    runpy.run_path(str(script), run_name='__main__')
            self.assertEqual(json.loads(receipt.read_text())['status'], 'failed')

    def test_matching_inventory_passes_and_changed_file_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            root = base / 'baseline'
            root.mkdir()
            data = root / 'data'
            data.write_bytes(b'original')
            inventory = base / 'inventory.json'
            inventory.write_text(json.dumps({'inventory': [{'path': 'data', 'type': 'file',
                'size': 8, 'sha256': hashlib.sha256(b'original').hexdigest()}]}))
            script = Path(__file__).with_name('verify_baseline_inventory.py')
            for content, expected in ((b'original', 'verified'), (b'modified', 'failed')):
                data.write_bytes(content)
                receipt = base / (expected + '.json')
                argv = [str(script), '--root', str(root), '--inventory', str(inventory), '--receipt', str(receipt)]
                with mock.patch.object(sys, 'argv', argv):
                    if expected == 'failed':
                        with self.assertRaises(ValueError):
                            runpy.run_path(str(script), run_name='__main__')
                    else:
                        runpy.run_path(str(script), run_name='__main__')
                self.assertEqual(json.loads(receipt.read_text())['status'], expected)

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
