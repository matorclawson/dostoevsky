#!/usr/bin/env python3
"""Check packed native member binding, including addons not runnable on this host."""
import unittest

import node_release_tarball as release


class PackedMembers(unittest.TestCase):
    def setUp(self):
        self.addons = {'linux-arm64': 'a' * 64, 'darwin-arm64': 'b' * 64}
        self.files = [{'path': 'package/' + name, 'sha256': 'f' * 64} for name in release.staging.PLAIN]
        self.files += [{'path': 'package/prebuilds/' + platform + '/dostoevsky.node', 'sha256': digest}
                       for platform, digest in self.addons.items()]

    def test_expected_package(self):
        release.verify_members(self.files, self.addons)

    def test_non_host_addon_tampering_rejected(self):
        self.files[-1]['sha256'] = 'c' * 64
        with self.assertRaises(release.common.Failed):
            release.verify_members(self.files, self.addons)

    def test_missing_extra_and_duplicate_rejected(self):
        for files in (self.files[:-1], self.files + [{'path': 'package/extra', 'sha256': 'd'}],
                      self.files[:-1] + [self.files[0]]):
            with self.subTest(files=files), self.assertRaises(release.common.Failed):
                release.verify_members(files, self.addons)


if __name__ == '__main__':
    unittest.main()
