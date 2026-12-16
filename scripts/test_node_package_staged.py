"""Platform labels must match the Linux ELF architecture."""
import os
import struct
import tempfile
import unittest

import node_package_staged


class LinuxMachineTests(unittest.TestCase):
    def test_platform_labels(self):
        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "addon.node")
            for machine, accepted, rejected in ((62, "linux-x64", "linux-arm64"),
                                                 (183, "linux-arm64", "linux-x64")):
                header = bytearray(20)
                header[:6] = b"\x7fELF\x02\x01"
                struct.pack_into("<H", header, 18, machine)
                with open(path, "wb") as f:
                    f.write(header)
                self.assertTrue(node_package_staged.linux_machine_matches(accepted, path))
                self.assertFalse(node_package_staged.linux_machine_matches(rejected, path))
                self.assertFalse(node_package_staged.linux_machine_matches("linux-other", path))
            with open(path, "wb") as f:
                f.write(b"not an ELF")
            self.assertFalse(node_package_staged.linux_machine_matches("linux-x64", path))


if __name__ == "__main__":
    unittest.main()
