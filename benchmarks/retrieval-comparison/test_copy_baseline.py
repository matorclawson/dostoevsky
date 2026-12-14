import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from copy_baseline import digest, inventory


class CopyInventoryTests(unittest.TestCase):
    def test_changed_or_symlinked_file_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            file = root / 'file'
            file.write_bytes(b'original')
            initial = file.lstat()
            moved = root / 'moved'
            file.rename(moved)
            file.write_bytes(b'replaced')
            with self.assertRaises(ValueError):
                digest(file, initial)
            file.unlink()
            file.symlink_to(moved)
            with self.assertRaises(OSError):
                digest(file, initial)

    def test_directory_read_error_does_not_return_partial_inventory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child = root / 'child'
            child.mkdir()
            (child / 'data').write_bytes(b'data')
            actual, _ = inventory(root)
            self.assertEqual([row['path'] for row in actual], ['child', 'child/data'])
            scandir = os.scandir

            def fail_child(path):
                if os.fspath(path) == os.fspath(child):
                    raise PermissionError('injected directory-read failure')
                return scandir(path)

            with mock.patch('os.scandir', side_effect=fail_child):
                with self.assertRaises(PermissionError):
                    inventory(root)


if __name__ == '__main__':
    unittest.main()
