"""Behavioral controls for the registry manifest preflight."""
import contextlib
import io
import pathlib
import shutil
import tempfile
import unittest
from unittest import mock

import check_registry_closure as check


class RegistryClosureTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = pathlib.Path(self.tmp.name)
        (self.root / 'rust' / 'crates').mkdir(parents=True)
        shutil.copy(check.ROOT / 'VERSION', self.root / 'VERSION')
        shutil.copy(check.ROOT / 'rust' / 'Cargo.toml', self.root / 'rust' / 'Cargo.toml')
        for name in check.ORDER:
            target = self.root / 'rust' / 'crates' / name
            target.mkdir()
            shutil.copy(check.ROOT / 'rust' / 'crates' / name / 'Cargo.toml', target / 'Cargo.toml')
        patcher = mock.patch.object(check, 'ROOT', self.root)
        patcher.start()
        self.addCleanup(patcher.stop)

    def replace(self, path, old, new):
        text = path.read_text()
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1))

    def run_check(self):
        with contextlib.redirect_stdout(io.StringIO()):
            check.main()

    def test_valid_closure(self):
        self.run_check()

    def test_mismatched_release_version_is_refused(self):
        (self.root / 'VERSION').write_text('9.9.9\n')
        with self.assertRaisesRegex(ValueError, 'VERSION and workspace version differ'):
            self.run_check()

    def test_changed_internal_dependency_is_refused(self):
        path = self.root / 'rust/crates/dostoevsky-core/Cargo.toml'
        self.replace(path, 'dostoevsky-format = { workspace = true }', 'dostoevsky-format = { workspace = false }')
        with self.assertRaisesRegex(ValueError, 'not a workspace dependency'):
            self.run_check()

    def test_changed_workspace_pin_is_refused(self):
        path = self.root / 'rust/Cargo.toml'
        version = (self.root / 'VERSION').read_text().strip()
        self.replace(path, f'version = "={version}"', 'version = "=9.9.9"')
        with self.assertRaisesRegex(ValueError, 'unexpected path or version pin'):
            self.run_check()

    def test_renamed_internal_dependency_is_refused(self):
        path = self.root / 'rust/crates/dostoevsky-core/Cargo.toml'
        with path.open('a') as stream:
            stream.write('\n[dependencies.hidden]\npackage = "dostoevsky-workflow"\nversion = "=0.6.0"\n')
        with self.assertRaisesRegex(ValueError, 'unexpected internal dependency hidden'):
            self.run_check()

    def test_target_specific_internal_dependency_is_refused(self):
        path = self.root / 'rust/crates/dostoevsky-core/Cargo.toml'
        with path.open('a') as stream:
            stream.write("\n[target.'cfg(unix)'.dependencies]\ndostoevsky-workflow = \"=0.6.0\"\n")
        with self.assertRaisesRegex(ValueError, 'unexpected internal dependency dostoevsky-workflow'):
            self.run_check()

    def test_facade_dependency_is_refused(self):
        path = self.root / 'rust/crates/dostoevsky-core/Cargo.toml'
        with path.open('a') as stream:
            stream.write('\n[dependencies.dostoevsky]\nversion = "=0.6.0"\n')
        with self.assertRaisesRegex(ValueError, 'internal dependency set changed'):
            self.run_check()

    def test_disabled_facade_feature_is_refused(self):
        path = self.root / 'rust/crates/dostoevsky/Cargo.toml'
        self.replace(path, 'workflow = ["dep:dostoevsky-workflow"]', 'workflow = []')
        with self.assertRaisesRegex(ValueError, 'facade workflow feature'):
            self.run_check()


if __name__ == '__main__':
    unittest.main()
