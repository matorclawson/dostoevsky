"""Exercise architecture and dependency checks using small ELF fixtures."""
import importlib.util
import struct
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("python_wheel", Path(__file__).resolve().parents[1] / "scripts/python_wheel.py")
if spec is None or spec.loader is None:
    raise ImportError("Cannot load scripts/python_wheel.py")
wheel = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wheel)


def elf(machine, loader, version="GLIBC_2.17", extra_tag=None, symbol="safe_symbol", definition=None, relocation=None, extra_tags=()):
    strings = b"\0" + loader.encode() + b"\0" + version.encode() + b"\0"
    symbol_offset = len(strings)
    strings += symbol.encode() + b"\0"
    dynsym = bytes(24) + struct.pack("<IBBHQQ", symbol_offset, 0x12, 0, 0, 0, 0)
    verneed = struct.pack("<HHIII", 1, 1, 1, 16, 0)
    vernaux = struct.pack("<IHHII", 0, 0, 2, len(loader) + 2, 0)
    section_count = 5 + (definition is not None)
    start = 64 + section_count * 64 + 2 * 56
    dynamic_size = 16 * (11 + (extra_tag is not None) + len(extra_tags) + 2 * (definition is not None) + 3 * (relocation is not None))
    dynamic_at = start + len(strings)
    verneed_at = dynamic_at + dynamic_size
    symbols_at = verneed_at + len(verneed + vernaux)
    tags = [(1, 1), (5, start), (10, len(strings)), (6, symbols_at), (11, 24),
            (0x6ffffffe, verneed_at), (0x6fffffff, 1), (4, symbols_at + len(dynsym) + 4),
            (0x6ffffff0, symbols_at + len(dynsym))]
    definition_at = symbols_at + len(dynsym) + 4 + 20
    if definition is not None:
        tags += [(0x6ffffffc, definition_at), (0x6ffffffd, 1)]
    if relocation is not None:
        relocation_at = definition_at + (28 if definition is not None else 0)
        tags += [(7, relocation_at), (8, 24), (9, 24)]
    if extra_tag is not None:
        tags.append((extra_tag, 0))
    tags.extend(extra_tags)
    # A bogus DT_NEEDED after DT_NULL must not be interpreted.
    tags += [(0, 0), (1, 0)]
    dynamic = b"".join(struct.pack("<qQ", tag, value) for tag, value in tags)
    header = bytearray(64)
    header[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<HH", header, 0x10, 3, machine)
    struct.pack_into("<Q", header, 0x28, 64)
    struct.pack_into("<Q", header, 0x20, 64 + section_count * 64)
    struct.pack_into("<HH", header, 0x36, 56, 2)
    struct.pack_into("<HH", header, 0x3a, 64, section_count)
    def section(kind, offset, size, link=0, info=0):
        return struct.pack("<IIQQQQIIQQ", 0, kind, 0, offset, offset, size, link, info, 0, 0)
    table = section(0, 0, 0) + section(3, start, len(strings))
    table += section(6, dynamic_at, len(dynamic), 1)
    table += section(0x6ffffffe, verneed_at, len(verneed + vernaux), 1, 1)
    table += section(11, symbols_at, len(dynsym), 1)
    hash_data = struct.pack("<5I", 1, 2, 1, 0, 0)
    definition_data = b""
    if definition is not None:
        definition_data = struct.pack("<HHHHIII", 1, 0, definition, 1, 0, 20, 0) + struct.pack("<II", 1, 0)
        table += section(0x6ffffffd, definition_at, len(definition_data), 1, 1)
    total = symbols_at + len(dynsym) + 4 + len(hash_data) + len(definition_data) + (24 if relocation is not None else 0)
    dynamic_program = struct.pack("<IIQQQQQQ", 2, 6, dynamic_at, dynamic_at, 0, len(dynamic), len(dynamic), 8)
    load = struct.pack("<IIQQQQQQ", 1, 6, 0, 0, 0, total, total, 4096)
    return bytes(header) + table + dynamic_program + load + strings + dynamic + verneed + vernaux + dynsym + struct.pack("<HH", 0, 2) + hash_data + definition_data + (struct.pack("<QQq", total - 8, relocation, 0) if relocation is not None else b"")


class LinuxWheelPlatform(unittest.TestCase):
    def test_initialization_function_mapping_and_array_pairs(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for tag in (12, 13):
                data = bytearray(elf(183, "libc.so.6", extra_tag=tag))
                dynamic_at = struct.unpack_from("<Q", data, 64 + 2 * 64 + 24)[0]
                program_at = struct.unpack_from("<Q", data, 0x20)[0]
                # Make the fixture's load executable and point at a file-backed byte.
                struct.pack_into("<I", data, program_at + 56 + 4, 7)
                struct.pack_into("<Q", data, dynamic_at + 9 * 16 + 8, 1)
                module.write_bytes(data)
                self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
                struct.pack_into("<Q", data, dynamic_at + 9 * 16 + 8, len(data))
                module.write_bytes(data)
                with self.assertRaisesRegex(wheel.Unsound, "initialization function"):
                    wheel.linux_floor(module)
            for tag in (25, 26, 27, 28):
                module.write_bytes(elf(183, "libc.so.6", extra_tag=tag))
                with self.assertRaisesRegex(wheel.Unsound, "incomplete initialization array"):
                    wheel.linux_floor(module)
            for address_tag, size_tag in ((25, 27), (26, 28)):
                for address, size, error in ((1, 8, None), (1, 7, "array size"),
                                             (999999, 8, "unmapped initialization array")):
                    module.write_bytes(elf(183, "libc.so.6", extra_tags=((address_tag, address), (size_tag, size))))
                    if error:
                        with self.assertRaisesRegex(wheel.Unsound, error):
                            wheel.linux_floor(module)
                    else:
                        self.assertEqual(wheel.linux_floor(module)[0], (2, 17))

    def test_loader_relocation_tables_reject_copy_and_bad_metadata(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            baseline = bytearray(elf(183, "libc.so.6", relocation=(1 << 32) | 1025))
            module.write_bytes(baseline)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            copy = bytearray(baseline)
            struct.pack_into("<Q", copy, len(copy) - 16, (1 << 32) | 1024)
            module.write_bytes(copy)
            with self.assertRaisesRegex(wheel.Unsound, "COPY relocation"):
                wheel.linux_floor(module)
            bad_type = bytearray(baseline)
            struct.pack_into("<Q", bad_type, len(bad_type) - 16, (1 << 32) | 0xffffffff)
            module.write_bytes(bad_type)
            with self.assertRaisesRegex(wheel.Unsound, "relocation type"):
                wheel.linux_floor(module)
            bad_target = bytearray(baseline)
            struct.pack_into("<Q", bad_target, len(bad_target) - 24, len(bad_target) - 7)
            module.write_bytes(bad_target)
            with self.assertRaisesRegex(wheel.Unsound, "relocation target"):
                wheel.linux_floor(module)
            readonly = bytearray(baseline)
            program_at = struct.unpack_from("<Q", readonly, 0x20)[0]
            struct.pack_into("<I", readonly, program_at + 56 + 4, 4)
            module.write_bytes(readonly)
            with self.assertRaisesRegex(wheel.Unsound, "relocation target"):
                wheel.linux_floor(module)
            bad_symbol = bytearray(baseline)
            struct.pack_into("<Q", bad_symbol, len(bad_symbol) - 16, (2 << 32) | 1025)
            module.write_bytes(bad_symbol)
            with self.assertRaisesRegex(wheel.Unsound, "relocation symbol"):
                wheel.linux_floor(module)
            dynamic_at = struct.unpack_from("<Q", baseline, 64 + 2 * 64 + 24)[0]
            # The RELASZ tag is the second of the three inserted before DT_NULL.
            for delta, value in ((10 * 16 + 8, 25), (9 * 16 + 8, len(baseline) + 1)):
                broken = bytearray(baseline)
                struct.pack_into("<Q", broken, dynamic_at + delta, value)
                module.write_bytes(broken)
                with self.assertRaises(wheel.Unsound):
                    wheel.linux_floor(module)

    def test_abs64_addend_and_symbol_bounds(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            data = bytearray(elf(183, "libc.so.6", relocation=(1 << 32) | 257))
            struct.pack_into("<q", data, len(data) - 8, 4)
            module.write_bytes(data)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            struct.pack_into("<Q", data, len(data) - 16, (2 << 32) | 257)
            module.write_bytes(data)
            with self.assertRaisesRegex(wheel.Unsound, "relocation symbol"):
                wheel.linux_floor(module)

    def test_relative_relocation_count_and_prefix(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            baseline = bytearray(elf(183, "libc.so.6", extra_tag=0x6ffffff9, relocation=1027))
            dynamic_at = struct.unpack_from("<Q", baseline, 64 + 2 * 64 + 24)[0]
            count_at = dynamic_at + 12 * 16 + 8
            struct.pack_into("<Q", baseline, count_at, 1)
            module.write_bytes(baseline)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            too_many = bytearray(baseline)
            struct.pack_into("<Q", too_many, count_at, 2)
            module.write_bytes(too_many)
            with self.assertRaisesRegex(wheel.Unsound, "relative relocation count"):
                wheel.linux_floor(module)
            wrong_type = bytearray(baseline)
            struct.pack_into("<Q", wrong_type, len(wrong_type) - 16, (1 << 32) | 1025)
            module.write_bytes(wrong_type)
            with self.assertRaisesRegex(wheel.Unsound, "relative relocation prefix"):
                wheel.linux_floor(module)

    def test_relocation_target_width_and_zero_fill_boundaries(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for kind, width in ((257, 8), (1025, 8), (1031, 16)):
                baseline = bytearray(elf(183, "libc.so.6", relocation=(1 << 32) | kind))
                for target, accepted in ((len(baseline) - width, True),
                                         (len(baseline) - width + 1, False)):
                    with self.subTest(kind=kind, target=target):
                        data = bytearray(baseline)
                        struct.pack_into("<Q", data, len(data) - 24, target)
                        module.write_bytes(data)
                        if accepted:
                            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
                        else:
                            with self.assertRaisesRegex(wheel.Unsound, "relocation target"):
                                wheel.linux_floor(module)
                # A writable zero-fill tail is mapped even though it is not file-backed.
                data = bytearray(baseline)
                program_at = struct.unpack_from("<Q", data, 0x20)[0]
                struct.pack_into("<Q", data, program_at + 56 + 40, len(data) + 32)
                struct.pack_into("<Q", data, len(data) - 24, len(data) + 32 - width)
                module.write_bytes(data)
                self.assertEqual(wheel.linux_floor(module)[0], (2, 17))

    def test_version_definition_namespace_and_mapping(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            valid = bytearray(elf(183, "libc.so.6", definition=3))
            module.write_bytes(valid)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            collision = bytearray(valid)
            struct.pack_into("<H", collision, len(collision) - 28 + 4, 2)
            module.write_bytes(collision)
            with self.assertRaisesRegex(wheel.Unsound, "inconsistent version definitions"):
                wheel.linux_floor(module)
            malformed = bytearray(valid)
            struct.pack_into("<I", malformed, len(malformed) - 28 + 12, 0)
            module.write_bytes(malformed)
            with self.assertRaises(wheel.Unsound):
                wheel.linux_floor(module)

    def test_symbol_version_indices(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = bytearray(elf(183, "libc.so.6"))
            versym = len(original) - 24
            for index in (1, 2, 0x8002):
                struct.pack_into("<H", original, versym + 2, index)
                module.write_bytes(original)
                self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            struct.pack_into("<H", original, versym + 2, 3)
            module.write_bytes(original)
            with self.assertRaisesRegex(wheel.Unsound, "unknown symbol version"):
                wheel.linux_floor(module)

    def test_defined_symbol_requires_known_version_definition(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            data = bytearray(elf(183, "libc.so.6", definition=3))
            section_offset = 64 + 4 * 64
            symbols_at = struct.unpack_from("<Q", data, section_offset + 24)[0]
            struct.pack_into("<H", data, symbols_at + 24 + 6, 1)
            for index in (1, 3, 0x8003):
                struct.pack_into("<H", data, symbols_at + 48 + 2, index)
                module.write_bytes(data)
                self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            struct.pack_into("<H", data, symbols_at + 48 + 2, 32766)
            module.write_bytes(data)
            with self.assertRaisesRegex(wheel.Unsound, "unknown symbol version"):
                wheel.linux_floor(module)

    def test_gnu_hash_bounds_and_required_hash(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = bytearray(elf(183, "libc.so.6"))
            dynamic_at = struct.unpack_from("<Q", original, 64 + 2 * 64 + 24)[0]
            hash_at = len(original)
            struct.pack_into("<qQ", original, dynamic_at + 7 * 16, 0x6ffffef5, hash_at)
            hashed = 5381
            for byte in b"safe_symbol":
                hashed = (hashed * 33 + byte) & 0xffffffff
            bloom = (1 << (hashed % 64)) | (1 << ((hashed >> 5) % 64))
            original.extend(struct.pack("<4IQII", 1, 1, 1, 5, bloom, 1, hashed | 1))
            load_at = 64 + 5 * 64 + 56
            struct.pack_into("<QQ", original, load_at + 32, len(original), len(original))
            module.write_bytes(original)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            for relative, value in ((0, 0), (4, 3), (8, 0), (12, 32), (24, 2), (28, 0)):
                with self.subTest(relative=relative):
                    broken = bytearray(original)
                    struct.pack_into("<I", broken, hash_at + relative, value)
                    module.write_bytes(broken)
                    with self.assertRaises(wheel.Unsound):
                        wheel.linux_floor(module)
            for relative, value in ((16, 0), (28, (hashed ^ 2) | 1)):
                broken = bytearray(original)
                struct.pack_into("<Q" if relative == 16 else "<I", broken, hash_at + relative, value)
                module.write_bytes(broken)
                with self.assertRaisesRegex(wheel.Unsound, "GNU hash lookup"):
                    wheel.linux_floor(module)
            # Two buckets cannot both claim the same chain; all-empty buckets
            # cannot leave a nonempty hashed symbol range uncovered.
            duplicate = bytearray(original[:hash_at])
            duplicate.extend(struct.pack("<4IQIII", 2, 1, 1, 5, 0, 1, 1, 1))
            struct.pack_into("<QQ", duplicate, load_at + 32, len(duplicate), len(duplicate))
            for first_bucket, second_bucket in ((1, 1), (0, 0)):
                broken = bytearray(duplicate)
                struct.pack_into("<II", broken, hash_at + 24, first_bucket, second_bucket)
                module.write_bytes(broken)
                with self.assertRaises(wheel.Unsound):
                    wheel.linux_floor(module)
            struct.pack_into("<qQ", original, dynamic_at + 7 * 16, 21, 0)
            module.write_bytes(original)
            with self.assertRaisesRegex(wheel.Unsound, "no loader hash"):
                wheel.linux_floor(module)

    def test_sysv_hash_bounds_symbol_section(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = bytearray(elf(183, "libc.so.6"))
            hash_at = len(original) - 20
            load_at = 64 + 5 * 64 + 56
            struct.pack_into("<QQ", original, load_at + 32, len(original), len(original))
            module.write_bytes(original)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            for relative, value in ((4, 1), (8, 2), (0, 0)):
                with self.subTest(relative=relative):
                    broken = bytearray(original)
                    struct.pack_into("<I", broken, hash_at + relative, value)
                    module.write_bytes(broken)
                    with self.assertRaises(wheel.Unsound):
                        wheel.linux_floor(module)
            broken = bytearray(original)
            struct.pack_into("<I", broken, hash_at + 16, 1)  # symbol 1 points to itself
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "cyclic ELF hash"):
                wheel.linux_floor(module)

            # A visible definition omitted from every bucket cannot be looked up.
            omitted = bytearray(original)
            symbol_at = struct.unpack_from("<Q", omitted, 64 + 4 * 64 + 24)[0] + 24
            struct.pack_into("<H", omitted, symbol_at + 6, 1)
            struct.pack_into("<H", omitted, symbol_at + 24 + 2, 1)
            struct.pack_into("<I", omitted, hash_at + 8, 0)
            module.write_bytes(omitted)
            with self.assertRaisesRegex(wheel.Unsound, "unindexed ELF hash definition"):
                wheel.linux_floor(module)

            # safe_symbol has SysV hash 0x06d745ec, so belongs in bucket 0 of 2.
            two_buckets = bytearray(original[:hash_at])
            two_buckets.extend(struct.pack("<6I", 2, 2, 1, 0, 0, 0))
            struct.pack_into("<QQ", two_buckets, load_at + 32, len(two_buckets), len(two_buckets))
            module.write_bytes(two_buckets)
            self.assertEqual(wheel.linux_floor(module)[0], (2, 17))
            struct.pack_into("<II", two_buckets, hash_at + 8, 0, 1)
            module.write_bytes(two_buckets)
            with self.assertRaisesRegex(wheel.Unsound, "ELF hash lookup"):
                wheel.linux_floor(module)

    def test_rejects_dynamic_section_mismatched_with_program_header(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 2 * 64 + 24, len(broken))
            broken.extend(b"\0" * 256)
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "PT_DYNAMIC|PT_LOAD"):
                wheel.linux_floor(module)
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 2 * 64 + 16, 0x1000)  # section virtual address
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "PT_DYNAMIC|PT_LOAD"):
                wheel.linux_floor(module)
            broken = bytearray(elf(183, "libc.so.6"))
            struct.pack_into("<Q", broken, 64 + 5 * 64 + 40, 0)  # segment memory size
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "PT_DYNAMIC|PT_LOAD"):
                wheel.linux_floor(module)

    def test_rejects_loader_table_mismatches(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            dynamic_at = struct.unpack_from("<Q", original, 64 + 2 * 64 + 24)[0]
            for index in (1, 2, 3, 4, 5, 6):
                with self.subTest(tag=index):
                    broken = bytearray(original)
                    value_at = dynamic_at + index * 16 + 8
                    struct.pack_into("<Q", broken, value_at, struct.unpack_from("<Q", broken, value_at)[0] + 1)
                    module.write_bytes(broken)
                    with self.assertRaises(wheel.Unsound):
                        wheel.linux_floor(module)
            broken = bytearray(original)
            struct.pack_into("<I", broken, 64 + 5 * 64 + 56, 0)  # remove PT_LOAD
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "PT_LOAD"):
                wheel.linux_floor(module)

    def test_rejects_malformed_version_chains(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            at = struct.unpack_from("<Q", original, 64 + 3 * 64 + 24)[0]
            for relative, fmt, value in ((0, "<H", 2), (2, "<H", 0), (8, "<I", 0),
                                         (12, "<I", 16), (28, "<I", 16)):
                with self.subTest(relative=relative):
                    broken = bytearray(original)
                    struct.pack_into(fmt, broken, at + relative, value)
                    module.write_bytes(broken)
                    with self.assertRaises(wheel.Unsound):
                        wheel.linux_floor(module)

    def test_rejects_overlapping_version_records(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            broken = bytearray(elf(183, "libc.so.6"))
            at = struct.unpack_from("<Q", broken, 64 + 3 * 64 + 24)[0]
            # Two needs: the second header aliases the first need's auxiliary.
            struct.pack_into("<I", broken, 64 + 3 * 64 + 44, 2)
            dynamic_at = struct.unpack_from("<Q", broken, 64 + 2 * 64 + 24)[0]
            struct.pack_into("<Q", broken, dynamic_at + 6 * 16 + 8, 2)
            struct.pack_into("<I", broken, at + 12, 16)
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "overlapping version records"):
                wheel.linux_floor(module)

    def test_rejects_invalid_load_even_when_another_maps_sections(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            for file_size, memory_size, address in ((2, 1, 0), (len(original) + 1024, len(original) + 1024, 0),
                                                     (1, 2, (1 << 64) - 1)):
                with self.subTest(file_size=file_size, memory_size=memory_size, address=address):
                    broken = bytearray(original)
                    phoff = len(broken)
                    old_phoff = struct.unpack_from("<Q", broken, 0x20)[0]
                    broken.extend(broken[old_phoff:old_phoff + 112])
                    broken.extend(struct.pack("<IIQQQQQQ", 1, 4, 0, address, 0, file_size, memory_size, 1))
                    struct.pack_into("<Q", broken, 0x20, phoff)
                    struct.pack_into("<H", broken, 0x38, 3)
                    module.write_bytes(broken)
                    with self.assertRaisesRegex(wheel.Unsound, "invalid PT_LOAD"):
                        wheel.linux_floor(module)

    def test_rejects_invalid_load_alignment(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            original = elf(183, "libc.so.6")
            load_at = 64 + 5 * 64 + 56
            for alignment, offset in ((3, 0), (4096, 1)):
                with self.subTest(alignment=alignment, offset=offset):
                    broken = bytearray(original)
                    struct.pack_into("<Q", broken, load_at + 8, offset)
                    struct.pack_into("<Q", broken, load_at + 48, alignment)
                    module.write_bytes(broken)
                    with self.assertRaisesRegex(wheel.Unsound, "invalid PT_LOAD"):
                        wheel.linux_floor(module)

    def test_rejects_overlapping_load_segment(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            broken = bytearray(elf(183, "libc.so.6"))
            # Add a third program header in trailing bytes, with a partial overlapping mapping.
            phoff = len(broken)
            old_phoff = struct.unpack_from("<Q", broken, 0x20)[0]
            broken.extend(broken[old_phoff:old_phoff + 112])
            broken.extend(struct.pack("<IIQQQQQQ", 1, 4, 0, 1, 0, 1, len(broken), 1))
            struct.pack_into("<Q", broken, 0x20, phoff)
            struct.pack_into("<H", broken, 0x38, 3)
            module.write_bytes(broken)
            with self.assertRaisesRegex(wheel.Unsound, "PT_LOAD"):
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

    def test_aarch64_glibc_versions_are_policy_scoped(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for version, floor in (("GLIBC_2.0", (2, 17)), ("GLIBC_2.18", (2, 18)),
                                   ("GLIBC_2.34", (2, 34)), ("GLIBC_2.35", (2, 35))):
                with self.subTest(version=version):
                    module.write_bytes(elf(183, "libc.so.6", version=version))
                    self.assertEqual(wheel.linux_floor(module, "aarch64")[0], floor)
            for version in ("GLIBC_2.19", "GLIBC_2.34.1", "GLIBC_2.36", "GLIBC_2.999"):
                with self.subTest(version=version):
                    module.write_bytes(elf(183, "libc.so.6", version=version))
                    with self.assertRaisesRegex(wheel.Unsound, "unsupported symbol versions"):
                        wheel.linux_floor(module, "aarch64")

    def test_flags_1_only_allows_now(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for flags in (0, 1, 0x800, 0x801, 0x80000000):
                with self.subTest(flags=flags):
                    data = bytearray(elf(183, "libc.so.6", extra_tag=0x6ffffffb))
                    dynamic_at = struct.unpack_from("<Q", data, 64 + 2 * 64 + 24)[0]
                    struct.pack_into("<Q", data, dynamic_at + 9 * 16 + 8, flags)
                    module.write_bytes(data)
                    if flags in (0, 1):
                        self.assertEqual(wheel.linux_floor(module, "aarch64")[0], (2, 17))
                    else:
                        with self.assertRaisesRegex(wheel.Unsound, "unsupported dynamic flags"):
                            wheel.linux_floor(module, "aarch64")

    def test_rejects_unverified_versions_and_dynamic_tags(self):
        with tempfile.TemporaryDirectory() as directory:
            module = Path(directory) / "module.so"
            for provider in ("libc.so.6", "libm.so.6", "libpthread.so.0", "ld-linux-aarch64.so.1"):
                with self.subTest(provider=provider):
                    module.write_bytes(elf(183, provider, version="GLIBC_2.17"))
                    self.assertEqual(wheel.linux_floor(module, "aarch64")[0], (2, 17))
            module.write_bytes(elf(183, "libgcc_s.so.1", version="GLIBC_2.17"))
            with self.assertRaisesRegex(wheel.Unsound, "unsupported symbol versions"):
                wheel.linux_floor(module, "aarch64")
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
            for tag in (15, 29, 35, 36, 37, 0x6ffffefb, 0x6ffffefc, 0x7ffffffd, 0x7fffffff):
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
