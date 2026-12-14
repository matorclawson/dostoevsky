import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class StorageReceiptTest(unittest.TestCase):
    def test_output_boundary(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as temp:
            base = Path(temp).resolve()
            root = base / 'store'
            root.mkdir()
            (root / 'data').write_bytes(b'abc')
            alias = base / 'alias'
            alias.symlink_to(root, target_is_directory=True)
            script = Path(__file__).with_name('persistent_storage_receipt.py')
            def run(output):
                return subprocess.run([sys.executable, str(script), '--root', 'store', str(root),
                                       '--out', str(output)], capture_output=True, text=True)
            for output in (root / 'receipt.json', alias / 'receipt.json'):
                with self.subTest(output=output):
                    self.assertNotEqual(run(output).returncode, 0)
                    self.assertFalse(output.exists())
            output = base / 'receipt.json'
            result = run(output)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(output.read_text())['total_logical_file_bytes'], 3)


if __name__ == '__main__':
    unittest.main()
