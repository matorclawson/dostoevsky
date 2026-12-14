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
                victim = wheels / 'pkg0-1-py3-none-any.whl'
                victim.write_bytes(b'changed')
                with self.assertRaisesRegex(ValueError, 'wheel hash differs'):
                    check.verify(wheels, bootstrap)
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
