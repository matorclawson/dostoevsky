"""Exercise architecture and dependency checks using small ELF fixtures."""
import importlib.util
import struct
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("python_wheel", Path(__file__).resolve().parents[1] / "scripts/python_wheel.py")
wheel = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wheel)


def elf(machine, loader, version="GLIBC_2.17", extra_tag=None, symbol="safe_symbol"):
    strings = b"\0" + loader.encode() + b"\0" + version.encode() + b"\0"
    symbol_offset = len(strings)
    strings += symbol.encode() + b"\0"
    dynsym = bytes(24) + struct.pack("<IBBHQQ", symbol_offset, 0x12, 0, 0, 0, 0)
    # A bogus DT_NEEDED after DT_NULL must not be interpreted.
    dynamic = struct.pack("<qQ", 1, 1)
    if extra_tag is not None:
        dynamic += struct.pack("<qQ", extra_tag, 0)
    dynamic += struct.pack("<qQqQ", 0, 0, 1, 0)
    verneed = struct.pack("<HHIII", 1, 1, 1, 16, 0)
    vernaux = struct.pack("<IHHII", 0, 0, 0, len(loader) + 2, 0)
    header = bytearray(64)
    header[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<HH", header, 0x10, 3, machine)
    struct.pack_into("<Q", header, 0x28, 64)
    struct.pack_into("<Q", header, 0x20, 64 + 5 * 64)
    struct.pack_into("<HH", header, 0x36, 56, 1)
    struct.pack_into("<HH", header, 0x3a, 64, 5)
    start = 64 + 5 * 64 + 56
    def section(kind, offset, size, link=0, info=0):
        return struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, offset, size, link, info, 0, 0)
    table = section(0, 0, 0) + section(3, start, len(strings))
    table += section(6, start + len(strings), len(dynamic), 1)
    table += section(0x6ffffffe, start + len(strings) + len(dynamic), len(verneed + vernaux), 1, 1)
    table += section(11, start + len(strings) + len(dynamic) + len(verneed + vernaux), len(dynsym), 1)
    program = struct.pack("<IIQQQQQQ", 2, 6, start + len(strings), 0, 0, len(dynamic), len(dynamic), 8)
    return bytes(header) + table + program + strings + dynamic + verneed + vernaux + dynsym


class LinuxWheelPlatform(unittest.TestCase):
    def test_rejects_dynamic_section_mismatched_with_program_header(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 2 * 64 + 24, len(broken))
            broken.extend(b"\0" * 48)
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "does not match PT_DYNAMIC"):
                wheel.linux_floor(module)
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 2 * 64 + 16, 0x1000)  # section virtual address
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "does not match PT_DYNAMIC"):
                wheel.linux_floor(module)
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 5 * 64 + 40, 0)  # segment memory size
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "does not match PT_DYNAMIC"):
                wheel.linux_floor(module)

    def test_rejects_missing_or_unterminated_dynamic_section(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            missing = bytearray(original)
            struct.pack_into("<I", missing, 64 + 2 * 64 + 4, 0)
            unterminated = bytearray(original)
            struct.pack_into("<Q", unterminated, 64 + 2 * 64 + 32, 16)
            for broken in (missing, unterminated):
                module.write_bytes(broken)
                with self.assertRaises(wheel.Unsound):
                    wheel.linux_floor(module)

    def test_rejects_malformed_sections_and_strings(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            variants = []
            broken = bytearray(original)
            struct.pack_into("<Q", broken, 0x28, len(broken) - 1)
            variants.append(broken)
            broken = bytearray(original)
            struct.pack_into("<Q", broken, 64 + 64 + 32, 1)  # truncate string section
            variants.append(broken)
            broken = bytearray(original)
            struct.pack_into("<Q", broken, 64 + 4 * 64 + 24, len(broken))  # dynsym offset
            variants.append(broken)
            for broken in variants:
                module.write_bytes(broken)
                with self.assertRaises(wheel.Unsound):
                    wheel.linux_floor(module)

    def test_old_policy_blacklist(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for symbol in ("__cxa_thread_atexit_impl", "__issignaling", "__issignalingf", "__issignalingl",
                           "pthread_getattr_default_np", "pthread_setattr_default_np"):
                with self.subTest(symbol=symbol):
                    module.write_bytes(elf(183, "libc.so.6", symbol=symbol))
                    with self.assertRaisesRegex(wheel.Unsound, "symbols blacklisted"):
                        wheel.linux_floor(module)
                    module.write_bytes(elf(183, "libc.so.6", version="GLIBC_2.34", symbol=symbol))
                    self.assertEqual(wheel.linux_floor(module)[0], (2, 34))

    def test_matching_architecture_and_loader_and_wrong_architecture(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for arch, machine, loader, other in (("aarch64", 183, "ld-linux-aarch64.so.1", "x86_64"),
                                                  ("x86_64", 62, "ld-linux-x86-64.so.2", "aarch64")):
                with self.subTest(arch=arch):
                    module.write_bytes(elf(machine, loader))
                    self.assertEqual(wheel.linux_floor(module, arch), ((2, 17), [loader]))
                    with self.assertRaisesRegex(wheel.Unsound, "not built for Linux"):
                        wheel.linux_floor(module, other)
                    with mock.patch.object(wheel.sys, "platform", "linux"), mock.patch.object(wheel.platform, "machine", return_value=arch):
                        if arch == "x86_64":
                            with self.assertRaisesRegex(wheel.Unsound, "not verified"):
                                wheel.platform_tag(module)
                        else:
                            self.assertEqual(wheel.platform_tag(module), "manylinux_2_17_" + arch)

    def test_rejects_unverified_versions_and_dynamic_tags(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for version in ("GLIBC_PRIVATE", "GLIBC_ABI_DT_RELR", "GCC_99.0"):
                with self.subTest(version=version):
                    module.write_bytes(elf(183, "libc.so.6", version=version))
                    with self.assertRaisesRegex(wheel.Unsound, "unsupported symbol versions"):
                        wheel.linux_floor(module, "aarch64")
            module.write_bytes(elf(183, "libgcc_s.so.1", version="GCC_3.0"))
            with self.assertRaisesRegex(wheel.Unsound, "no GLIBC"):
                wheel.linux_floor(module, "aarch64")
            module.write_bytes(elf(183, "libc.so.6", version="GCC_3.0"))
            with self.assertRaisesRegex(wheel.Unsound, "unsupported symbol versions"):
                wheel.linux_floor(module, "aarch64")
            module.write_bytes(elf(183, "libgcc_s.so.1", version="GCC_7.0.0"))
            with self.assertRaisesRegex(wheel.Unsound, "unsupported symbol versions"):
                wheel.linux_floor(module, "aarch64")
            for tag in (15, 29, 35, 36, 37):
                with self.subTest(tag=tag):
                    module.write_bytes(elf(183, "libc.so.6", extra_tag=tag))
                    with self.assertRaisesRegex(wheel.Unsound, "unsupported dynamic tag"):
                        wheel.linux_floor(module, "aarch64")

    def test_rejects_foreign_loader_and_unsupported_host(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            module.write_bytes(elf(62, "ld-linux-aarch64.so.1"))
            with self.assertRaisesRegex(wheel.Unsound, "unsupported Linux ELF architecture"):
                wheel.linux_floor(module, "riscv64")
            with self.assertRaisesRegex(wheel.Unsound, "libraries a manylinux wheel may not need"):
                wheel.linux_floor(module, "x86_64")
            broken = bytearray(elf(183, "ld-linux-aarch64.so.1"))
            struct.pack_into("<H", broken, 0x10, 2)
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "not a shared ELF object"):
                wheel.linux_floor(module, "aarch64")
            with mock.patch.object(wheel.sys, "platform", "linux"), mock.patch.object(wheel.platform, "machine", return_value="riscv64"):
                with self.assertRaisesRegex(wheel.Unsound, "unsupported Linux wheel architecture"):
                    wheel.platform_tag(module)


if __name__ == "__main__":
    unittest.main()
