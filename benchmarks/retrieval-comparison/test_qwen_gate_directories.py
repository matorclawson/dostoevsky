import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from qwen_offline_smoke import gate_directories


class GateDirectoriesTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP'])
        self.addCleanup(self.temp.cleanup)
        self.stage = Path(self.temp.name).resolve()
        (self.stage / 'tmp').mkdir()
        (self.stage / 'result').mkdir()
        (self.stage / 'other').mkdir()
        self.env = {'ZEO_STAGE': str(self.stage), 'TMPDIR': str(self.stage / 'tmp'),
                    'ZEO_RESULT': str(self.stage / 'result')}

    def test_expected_layout(self):
        with patch.dict(os.environ, self.env, clear=True):
            self.assertEqual(gate_directories(), (self.stage / 'tmp', self.stage / 'result'))

    def test_missing_and_outside_paths_fail(self):
        for key in self.env:
            with self.subTest(missing=key), patch.dict(os.environ, {k: v for k, v in self.env.items() if k != key}, clear=True):
                with self.assertRaises(KeyError):
                    gate_directories()
        for key in ('TMPDIR', 'ZEO_RESULT'):
            with self.subTest(outside=key), patch.dict(os.environ, self.env | {key: str(self.stage / 'other')}, clear=True):
                with self.assertRaises(ValueError):
                    gate_directories()

    def test_symlink_escape_fails(self):
        (self.stage / 'tmp').rmdir()
        (self.stage / 'tmp').symlink_to(self.stage / 'other', target_is_directory=True)
        with patch.dict(os.environ, self.env, clear=True), self.assertRaises(ValueError):
            gate_directories()


if __name__ == '__main__':
    unittest.main()
