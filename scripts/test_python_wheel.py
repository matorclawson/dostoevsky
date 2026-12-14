"""Checks that a wheel's Linux tag cannot claim another ELF architecture."""

import os
import struct
import tempfile
import unittest
from unittest import mock

import python_wheel


class LinuxArchitecture(unittest.TestCase):
    def test_rejects_x86_64_even_when_host_is_aarch64(self):
        header = bytearray(64)
        header[:6] = b"\x7fELF\x02\x01"
        struct.pack_into("<H", header, 0x10, 3)  # ET_DYN
        struct.pack_into("<H", header, 0x12, 62)  # EM_X86_64
        with tempfile.TemporaryDirectory() as directory:
            module = os.path.join(directory, "module.so")
            with open(module, "wb") as file:
                file.write(header)
            with mock.patch.object(python_wheel.sys, "platform", "linux"), mock.patch.object(
                python_wheel.platform, "machine", return_value="aarch64"
            ):
                with self.assertRaisesRegex(python_wheel.Unsound, "not built for Linux aarch64"):
                    python_wheel.platform_tag(module)

    def test_aarch64_reaches_section_validation(self):
        header = bytearray(64)
        header[:6] = b"\x7fELF\x02\x01"
        struct.pack_into("<H", header, 0x10, 3)  # ET_DYN
        struct.pack_into("<H", header, 0x12, 183)  # EM_AARCH64
        with tempfile.TemporaryDirectory() as directory:
            module = os.path.join(directory, "module.so")
            with open(module, "wb") as file:
                file.write(header)
            with self.assertRaisesRegex(python_wheel.Unsound, "no section table"):
                python_wheel.linux_floor(module)
