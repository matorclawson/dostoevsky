import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import reference_wheelhouse_check as check


def sha(data):
    return hashlib.sha256(data).hexdigest()


class WheelhouseCheckTest(unittest.TestCase):
    def test_exact_inventory_and_modified_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wheels, bootstrap = root / 'wheels', root / 'bootstrap'
            wheels.mkdir()
            bootstrap.mkdir()
            manifest, requirements = [], []
            for i in range(33):
                name = f'pkg{i}-1-py3-none-any.whl'
                data = name.encode()
                (wheels / name).write_bytes(data)
                manifest.append(f'{sha(data)}  {name}\n')
                requirements.append(f'pkg{i}==1 --hash=sha256:{sha(data)}\n')
            manifest_data = ''.join(manifest).encode()
            requirements_data = ''.join(requirements).encode()
            (wheels / 'SHA256SUMS').write_bytes(manifest_data)
            (bootstrap / 'exact-requirements.txt').write_bytes(requirements_data)
            (bootstrap / 'pip-26.1.2-py3-none-any.whl').write_bytes(b'pip')
            with mock.patch.multiple(check, MANIFEST_SHA256=sha(manifest_data),
                                     REQUIREMENTS_SHA256=sha(requirements_data), PIP_SHA256=sha(b'pip')):
                self.assertEqual(check.verify(wheels, bootstrap), 33)
                with check.snapshot_inputs(wheels, bootstrap, root) as (wheel_copy, boot_copy):
                    (wheels / 'pkg0-1-py3-none-any.whl').write_bytes(b'replaced')
                    self.assertEqual(check.verify(wheel_copy, boot_copy), 33)
                    (wheels / 'pkg0-1-py3-none-any.whl').write_bytes(b'pkg0-1-py3-none-any.whl')
                self.assertFalse(wheel_copy.exists())
                with self.assertRaisesRegex(ValueError, 'wheel hash differs'):
                    with check.snapshot_inputs(wheels, bootstrap, root) as (wheel_copy, boot_copy):
                        (wheel_copy / 'pkg0-1-py3-none-any.whl').write_bytes(b'mutated')
                self.assertFalse(wheel_copy.exists())
                with self.assertRaisesRegex(ValueError, 'snapshot directory inventory differs'):
                    with check.snapshot_inputs(wheels, bootstrap, root) as (wheel_copy, boot_copy):
                        (wheel_copy / 'unexpected.txt').write_bytes(b'extra')
                with self.assertRaisesRegex(ValueError, 'snapshot directory inventory differs'):
                    with check.snapshot_inputs(wheels, bootstrap, root) as (wheel_copy, boot_copy):
                        (boot_copy / 'unexpected').mkdir()
                with self.assertRaisesRegex(ValueError, 'bootstrap hash differs'):
                    with check.snapshot_inputs(wheels, bootstrap, root) as (wheel_copy, boot_copy):
                        (boot_copy / 'pip-26.1.2-py3-none-any.whl').write_bytes(b'mutated')
                original_read = Path.read_bytes
                def replace_after_read(path):
                    data = original_read(path)
                    if path == wheels / 'SHA256SUMS':
                        path.write_bytes(b'replaced after read')
                    if path == bootstrap / 'exact-requirements.txt':
                        path.write_bytes(b'replaced after read')
                    return data
                with mock.patch.object(Path, 'read_bytes', replace_after_read):
                    self.assertEqual(check.verify(wheels, bootstrap), 33)
                (wheels / 'SHA256SUMS').write_bytes(manifest_data)
                (bootstrap / 'exact-requirements.txt').write_bytes(requirements_data)
                victim = wheels / 'pkg0-1-py3-none-any.whl'
                victim.write_bytes(b'changed')
                with self.assertRaisesRegex(ValueError, 'wheel hash differs'):
                    check.verify(wheels, bootstrap)
                with self.assertRaisesRegex(ValueError, 'wheel hash differs'):
                    with check.snapshot_inputs(wheels, bootstrap, root):
                        pass
                victim.write_bytes(victim.name.encode())
                (wheels / 'extra-1-py3-none-any.whl').write_bytes(b'extra')
                with self.assertRaisesRegex(ValueError, 'inventory differs'):
                    check.verify(wheels, bootstrap)
                (wheels / 'extra-1-py3-none-any.whl').unlink()
                (bootstrap / 'pip-26.1.2-py3-none-any.whl').write_bytes(b'changed')
                with self.assertRaisesRegex(ValueError, 'bootstrap hash differs'):
                    check.verify(wheels, bootstrap)


if __name__ == '__main__':
    unittest.main()
