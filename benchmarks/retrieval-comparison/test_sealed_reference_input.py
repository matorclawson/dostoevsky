import hashlib
import os
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest

from sealed_reference_input import sealed_input


class ArgumentTest(unittest.TestCase):
    def test_rejects_invalid_arguments_before_open(self):
        for digest, limit in [('invalid', 10), ('0' * 64, 0), ('0' * 64, True)]:
            with self.subTest(digest=digest, limit=limit), self.assertRaises(ValueError):
                with sealed_input('/does/not/exist', digest, limit):
                    pass


@unittest.skipUnless(hasattr(os, 'memfd_create'), 'requires Linux memfd')
class SealedInputTest(unittest.TestCase):
    def test_verified_bytes_are_immutable_and_fd_is_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'wheel'
            path.write_bytes(b'original')
            with sealed_input(path, hashlib.sha256(b'original').hexdigest(), 16) as fd:
                path.write_bytes(b'replaced')
                self.assertEqual(os.read(fd, 16), b'original')
                with self.assertRaises(PermissionError):
                    os.pwrite(fd, b'x', 0)
                with self.assertRaises(PermissionError):
                    os.ftruncate(fd, 0)
            with self.assertRaises(OSError):
                os.fstat(fd)

    def test_child_receives_sealed_descriptor_after_source_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'wheel'
            path.write_bytes(b'original')
            digest = hashlib.sha256(b'original').hexdigest()
            with sealed_input(path, digest, 16) as fd:
                path.write_bytes(b'replaced')
                child = subprocess.run(
                    [sys.executable, '-c', 'import os,sys; sys.stdout.buffer.write(os.pread(int(sys.argv[1]), 16, 0))', str(fd)],
                    pass_fds=(fd,), check=True, stdout=subprocess.PIPE)
                self.assertEqual(child.stdout, b'original')

    def test_exception_closes_descriptor(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'wheel'
            path.write_bytes(b'original')
            with self.assertRaisesRegex(RuntimeError, 'injected'):
                with sealed_input(path, hashlib.sha256(b'original').hexdigest(), 16) as fd:
                    raise RuntimeError('injected')
            with self.assertRaises(OSError):
                os.fstat(fd)

    def test_rejects_bad_hash_size_and_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'wheel'
            path.write_bytes(b'original')
            digest = hashlib.sha256(b'original').hexdigest()
            with self.assertRaisesRegex(ValueError, 'hash differs'):
                with sealed_input(path, '0' * 64, 16):
                    pass
            with self.assertRaisesRegex(ValueError, 'bounded'):
                with sealed_input(path, digest, 3):
                    pass
            link = Path(directory) / 'link'
            link.symlink_to(path)
            with self.assertRaises(OSError):
                with sealed_input(link, digest, 16):
                    pass


if __name__ == '__main__':
    unittest.main()
