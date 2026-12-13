import hashlib
import base64
import importlib.util
import json
import io
import tempfile
import unittest
from unittest import mock
import warnings
import zipfile
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("wheel_verifier", Path(__file__).resolve().parents[1] / "scripts/verify_publish_wheels.py")
verifier = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(verifier)
NAME = "pydostoevsky-0.6.0-cp310-abi3-manylinux_2_17_aarch64.whl"
META = "pydostoevsky-0.6.0.dist-info/METADATA"


class VerifyWheelsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.artifacts = self.root / "artifacts"
        self.artifacts.mkdir()
        self.manifest = self.root / "manifest.json"
        self.wheel = self.artifacts / NAME
        self.make_wheel()
        self.write_manifest()

    def make_wheel(self, metadata=b"Name: pydostoevsky\nVersion: 0.6.0\n\n", duplicate=False):
        wheel_info = "pydostoevsky-0.6.0.dist-info/WHEEL"
        record = "pydostoevsky-0.6.0.dist-info/RECORD"
        files = {META: metadata, wheel_info: b"Wheel-Version: 1.0\nTag: cp310-abi3-manylinux_2_17_aarch64\n\n"}
        rows = []
        for name, content in files.items():
            digest = base64.urlsafe_b64encode(hashlib.sha256(content).digest()).rstrip(b"=").decode()
            rows.append(f"{name},sha256={digest},{len(content)}")
        files[record] = ("\n".join(rows + [record + ",,", ""])).encode()
        with zipfile.ZipFile(self.wheel, "w") as archive:
            for name, content in files.items():
                archive.writestr(name, content)
            if duplicate:
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", UserWarning)
                    archive.writestr(META, metadata)

    def write_manifest(self, digest=None, name=NAME, version="0.6.0"):
        digest = digest or hashlib.sha256(self.wheel.read_bytes()).hexdigest()
        self.manifest.write_text(json.dumps({"version": version, "wheels": {name: digest}, "targets": ["cp310-abi3-manylinux_2_17_aarch64"]}))

    def test_accepts_matching_wheel(self):
        self.assertEqual(verifier.verify(self.artifacts, self.manifest), 1)

    def test_rejects_modified_artifact(self):
        self.wheel.write_bytes(self.wheel.read_bytes() + b"tamper")
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_extra_or_missing_artifacts(self):
        (self.artifacts / "unexpected.tar.gz").write_bytes(b"sdist")
        with self.assertRaisesRegex(ValueError, "directory does not match"):
            verifier.verify(self.artifacts, self.manifest)
        (self.artifacts / "unexpected.tar.gz").unlink()
        self.wheel.unlink()
        with self.assertRaisesRegex(ValueError, "directory does not match"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_wrong_metadata_even_with_matching_digest(self):
        self.make_wheel(b"Name: other\nVersion: 0.6.0\n\n")
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "identity mismatch"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_duplicate_members_even_with_matching_digest(self):
        self.make_wheel(duplicate=True)
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "duplicate wheel members"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_missing_extra_and_duplicate_targets(self):
        for targets in ([], ["cp310-abi3-macosx_11_0_arm64"], ["cp310-abi3-manylinux_2_17_aarch64", "cp310-abi3-manylinux_2_17_aarch64"], ["cp310-abi3-manylinux_2_17_aarch64", "cp310-abi3-macosx_11_0_arm64"]):
            with self.subTest(targets=targets):
                self.write_manifest()
                manifest = json.loads(self.manifest.read_text())
                manifest["targets"] = targets
                self.manifest.write_text(json.dumps(manifest))
                with self.assertRaises(ValueError):
                    verifier.verify(self.artifacts, self.manifest)

    def test_rejects_duplicate_manifest_keys(self):
        digest = hashlib.sha256(self.wheel.read_bytes()).hexdigest()
        self.manifest.write_text('{"version":"0.6.0","wheels":{"' + NAME + '":"' + digest + '","' + NAME + '":"' + digest + '"}}')
        with self.assertRaisesRegex(ValueError, "duplicate manifest key"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_wrong_dist_info_directory(self):
        with zipfile.ZipFile(self.wheel, "w") as archive:
            archive.writestr("pydostoevsky-9.9.9.dist-info/METADATA", b"Name: pydostoevsky\nVersion: 0.6.0\n\n")
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "distribution metadata"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_unsafe_and_foreign_members(self):
        for member in ("../escape", "/absolute", "dir\\file", "other-1.dist-info/METADATA"):
            with self.subTest(member=member):
                self.make_wheel()
                with zipfile.ZipFile(self.wheel, "a") as archive:
                    archive.writestr(member, b"bad")
                self.write_manifest()
                with self.assertRaises(ValueError):
                    verifier.verify(self.artifacts, self.manifest)

    def test_rejects_wheel_tag_and_record_tampering(self):
        for target, replacement, error in (("WHEEL", b"Tag: cp311-abi3-other\n\n", "tag mismatch"), ("RECORD", b"bogus,,\n", "RECORD")):
            with self.subTest(target=target):
                self.make_wheel()
                with zipfile.ZipFile(self.wheel) as archive:
                    contents = {n: archive.read(n) for n in archive.namelist()}
                key = next(n for n in contents if n.endswith("/" + target))
                contents[key] = replacement
                with zipfile.ZipFile(self.wheel, "w") as archive:
                    for name, content in contents.items():
                        archive.writestr(name, content)
                self.write_manifest()
                with self.assertRaisesRegex(ValueError, error):
                    verifier.verify(self.artifacts, self.manifest)

    def test_rejects_excess_members_and_expanded_bytes(self):
        for constant, limit in (("MAX_MEMBERS", 2), ("MAX_MEMBER_BYTES", 10), ("MAX_TOTAL_BYTES", 10)):
            with self.subTest(limit=constant), mock.patch.object(verifier, constant, limit):
                with self.assertRaisesRegex(ValueError, "too many|expanded size"):
                    verifier.verify(self.artifacts, self.manifest)

    def test_streamed_backstop_checks_actual_bytes(self):
        original_open = zipfile.ZipFile.open

        def inflated(archive, name, *args, **kwargs):
            if name == META:
                return io.BytesIO(b"x" * 513)
            return original_open(archive, name, *args, **kwargs)

        # Declared member sizes fit 512 bytes; the simulated stream exceeds it.
        with mock.patch.object(verifier, "MAX_MEMBER_BYTES", 512), mock.patch.object(zipfile.ZipFile, "open", inflated):
            with self.assertRaisesRegex(ValueError, "expanded size limit"):
                verifier.verify(self.artifacts, self.manifest)

    def test_rejects_symlink_wheel_member(self):
        self.make_wheel()
        info = zipfile.ZipInfo("pydostoevsky/link")
        info.create_system = 3
        info.external_attr = 0o120777 << 16
        with zipfile.ZipFile(self.wheel, "a") as archive:
            archive.writestr(info, "../outside")
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "non-regular wheel member"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_symlink_manifest_and_directory(self):
        linked_manifest = self.root / "linked.json"
        linked_manifest.symlink_to(self.manifest)
        linked_directory = self.root / "linked-dir"
        linked_directory.symlink_to(self.artifacts, target_is_directory=True)
        for directory, manifest in ((self.artifacts, linked_manifest), (linked_directory, self.manifest)):
            with self.assertRaisesRegex(ValueError, "symlinked"):
                verifier.verify(directory, manifest)

    def test_rejects_oversized_metadata(self):
        self.make_wheel(b"X" * (1024 * 1024 + 1))
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "oversized"):
            verifier.verify(self.artifacts, self.manifest)

    def test_open_regular_rejects_final_symlink_and_nonfile(self):
        linked = self.root / "linked-file"
        linked.symlink_to(self.wheel)
        with self.assertRaises(OSError):
            verifier.open_regular(linked)
        with self.assertRaisesRegex(ValueError, "not a regular file"):
            verifier.open_regular(self.artifacts)

    def test_rejects_symlink_artifact(self):
        target = self.root / NAME
        self.wheel.rename(target)
        self.wheel.symlink_to(target)
        with self.assertRaisesRegex(ValueError, "directory does not match"):
            verifier.verify(self.artifacts, self.manifest)

    def test_rejects_manifest_version_mismatch(self):
        self.write_manifest(version="0.6.1")
        with self.assertRaisesRegex(ValueError, "version mismatch"):
            verifier.verify(self.artifacts, self.manifest)


if __name__ == "__main__":
    unittest.main()
