#!/usr/bin/env python3
"""Builds the package of the Python module of the Rust engine: a wheel for this platform and a source distribution.

  python_wheel.py [--cargo CARGO] [--out DIR] build          the wheel and the source distribution, into DIR
  python_wheel.py [--cargo CARGO] [--out DIR] wheel | sdist  one of the two
  python_wheel.py check FILE                                 read a wheel or a source distribution back
  python_wheel.py [--out DIR] test                           install the wheel and run the module's tests

The install name is pydostoevsky, the import name pydostoevsky, the version the one in VERSION. Only the
standard library is used. Nothing here uploads anything.

The wheel holds one file per platform, for every CPython from 3.10 on (the stable ABI): the module, built with the
profile `addon` of rust/Cargo.toml with the lock as it is, the license and three files of metadata. The platform
tag is read from the built file and checked, not assumed:
  Linux   the newest GLIBC symbol version the file asks for gives manylinux_2_NN; the libraries it needs must be
          the few a manylinux wheel may need. Both are read from the ELF file itself.
  macOS   the deployment target the file was built for (LC_BUILD_VERSION) must be the one asked for, 11.0.

The source distribution holds the Rust workspace's manifests, lock and crates, the license, VERSION and this script,
which is also its build backend (PEP 517, no build requirement): `pip install` of it needs cargo and, unless the
crates are already there, the network. A wheel built that way carries the plain tag of the machine that built it.

Entries of both archives are sorted and carry one fixed time and fixed modes, and the module is compiled with the
directories of the build replaced in the paths it keeps, so the same source gives the same bytes from the same
toolchain and Python, wherever it is built.

`test` makes a virtual environment with the interpreter that runs this script, installs the wheel into it with pip
(no index), and runs the module's tests from a directory outside the checkout. The release target builds wheels only;
the source distribution commands remain experimental and are not approved for release.

Exit status: 0 done and sound, 1 otherwise.
"""
import argparse
import base64
import gzip
import hashlib
import io
import json
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import sysconfig
import tarfile
import tempfile
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DISTRIBUTION = "pydostoevsky"  # the archives' file names and the dist-info: the install name, normalized
PROJECT = "pydostoevsky"
MODULE = "pydostoevsky.abi3.so"
PYTHON_TAG, ABI_TAG = "cp310", "abi3"
MACOS_TARGET = (11, 0)
# What a manylinux wheel may ask the system for, of the libraries a Rust library with no C dependency links.
LINUX_ALLOWED = {"libc.so.6", "libm.so.6", "libgcc_s.so.1", "libpthread.so.0", "libdl.so.2", "librt.so.1",
                 }
# 1 January 1980, the earliest time a zip entry can carry; the source distribution's entries carry it too.
FIXED_TIME = (1980, 1, 1, 0, 0, 0)
FIXED_SECONDS = 315532800
# The source distribution: these, as git lists them in a checkout, and as they lie in an unpacked distribution.
SOURCES = ["LICENSE", "VERSION", "scripts/python_wheel.py", "rust/Cargo.toml", "rust/Cargo.lock",
           "rust/rust-toolchain.toml", "rust/.cargo/config.toml", "rust/crates"]
README = "rust/crates/dostoevsky-py/README.md"
TESTS = "rust/crates/dostoevsky-py/tests/test_binding.py"
PYPROJECT = """[build-system]
requires = []
build-backend = "python_wheel"
backend-path = ["scripts"]
"""


class Unsound(Exception):
    pass


def version():
    with open(os.path.join(ROOT, "VERSION")) as f:
        text = f.read().strip()
    if not re.fullmatch(r"\d+\.\d+\.\d+((a|b|rc)\d+)?", text):
        raise Unsound("VERSION holds %r, which is not a version a package can carry" % text)
    return text


def metadata():
    """The core metadata, the same bytes in the wheel's METADATA and the source distribution's PKG-INFO."""
    with open(os.path.join(ROOT, README), encoding="utf-8") as f:
        readme = f.read()
    return "\n".join([
        "Metadata-Version: 2.4",
        "Name: %s" % PROJECT,
        "Version: %s" % version(),
        "Summary: The Dostoevsky durable log engine, embedded in a Python process",
        "Project-URL: Homepage, https://github.com/rodriveracom/dostoevsky",
        "Project-URL: Source, https://github.com/rodriveracom/dostoevsky/tree/main/rust/crates/dostoevsky-py",
        "License-Expression: MIT",
        "License-File: LICENSE",
        "Requires-Python: >=3.10",
        "Classifier: Programming Language :: Python :: 3",
        "Classifier: Programming Language :: Python :: 3 :: Only",
        "Classifier: Programming Language :: Rust",
        "Classifier: Operating System :: POSIX :: Linux",
        "Classifier: Operating System :: MacOS",
        "Description-Content-Type: text/markdown",
        "",
        readme,
    ]).encode("utf-8")


def path_remaps(cargo):
    """Compiler flags that replace the directories of this build in the paths the library keeps (of panic messages).

    Without them the file that is given to others names the directories of whoever built it, and is other bytes
    for each place it is built in. Where two prefixes match a path, the compiler takes the one given last.
    """
    listed = subprocess.run([cargo, "metadata", "--format-version", "1", "--locked", "--offline"],
                            cwd=os.path.join(ROOT, "rust"), stdout=subprocess.PIPE)
    if listed.returncode != 0:
        raise Unsound("cargo metadata failed")
    workspace = json.loads(listed.stdout)
    remaps = [(ROOT, "dostoevsky"), (workspace["target_directory"], "target")]
    members = set(workspace["workspace_members"])
    crates = {os.path.dirname(os.path.dirname(p["manifest_path"])) for p in workspace["packages"] if p["id"] not in members}
    remaps += [(directory, "crates") for directory in sorted(crates)]
    return ["--remap-path-prefix=%s=%s" % remap for remap in remaps]


def built_module(cargo, offline):
    """Builds the library and returns the path Cargo reports for it. `offline` is the build of a wheel for others."""
    command = [cargo, "build", "--profile", "addon", "--locked", "--message-format=json", "-p", "dostoevsky-py"]
    environment = dict(os.environ)
    if offline:
        command.append("--offline")
        flags = environment.pop("RUSTFLAGS", "").split()
        if environment.get("CARGO_ENCODED_RUSTFLAGS"):
            flags = environment["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
        environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags + path_remaps(cargo))
    if sys.platform == "darwin" and offline:
        environment["MACOSX_DEPLOYMENT_TARGET"] = "%d.%d" % MACOS_TARGET
    try:
        done = subprocess.run(command, cwd=os.path.join(ROOT, "rust"), stdout=subprocess.PIPE, env=environment)
    except OSError as e:
        raise Unsound("cargo could not be run (%s): the module is built from Rust source, see %s" % (e, README))
    if done.returncode != 0:
        raise Unsound("cargo build failed")
    built = []
    for line in done.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if (message.get("reason") == "compiler-artifact" and message["target"]["name"] == "dostoevsky_py"
                and "cdylib" in message["target"]["kind"]):
            built += [f for f in message["filenames"] if f.endswith((".so", ".dylib"))]
    if len(built) != 1:
        raise Unsound("cargo reported %d libraries for dostoevsky-py: %s" % (len(built), built))
    return built[0]


def linux_floor(module, architecture="aarch64"):
    """The glibc floor of a 64-bit little-endian ELF file and the libraries it needs, read from its sections."""
    with open(module, "rb") as f:
        data = f.read()
    if len(data) < 64 or data[:6] != b"\x7fELF\x02\x01":
        raise Unsound("%s is not a 64-bit little-endian ELF file" % module)
    if architecture not in ("aarch64", "x86_64"):
        raise Unsound("unsupported Linux ELF architecture: %s" % architecture)
    elf_type, machine = struct.unpack_from("<HH", data, 0x10)
    if elf_type != 3:  # ET_DYN
        raise Unsound("%s is not a shared ELF object" % module)
    expected = {"aarch64": 183, "x86_64": 62}[architecture]  # EM_AARCH64, EM_X86_64
    if machine != expected:
        raise Unsound("%s is not built for Linux %s (ELF machine %d)" % (module, architecture, machine))
    section_at, = struct.unpack_from("<Q", data, 0x28)
    entry_size, count = struct.unpack_from("<HH", data, 0x3A)
    if section_at == 0 or count == 0 or entry_size != 64 or section_at + count * 64 > len(data):
        raise Unsound("%s has no section table to read" % module)
    sections = [struct.unpack_from("<IIQQQQIIQQ", data, section_at + i * 64) for i in range(count)]
    program_at, = struct.unpack_from("<Q", data, 0x20)
    program_size, program_count = struct.unpack_from("<HH", data, 0x36)
    if not program_at or not program_count or program_size != 56 or program_at + program_count * 56 > len(data):
        raise Unsound("%s has no valid program table" % module)
    programs = [struct.unpack_from("<IIQQQQQQ", data, program_at + i * 56) for i in range(program_count)]
    dynamic_programs = [p for p in programs if p[0] == 2]  # PT_DYNAMIC

    def name(table, at):
        if table >= len(sections) or sections[table][1] != 3:
            raise Unsound("%s has an invalid string table" % module)
        offset, size = sections[table][4:6]
        if offset + size > len(data) or at >= size:
            raise Unsound("%s has an invalid string offset" % module)
        start, end = offset + at, offset + size
        terminator = data.find(b"\0", start, end)
        if terminator < 0:
            raise Unsound("%s has an unterminated string" % module)
        try:
            return data[start:terminator].decode("ascii")
        except UnicodeDecodeError:
            raise Unsound("%s has a non-ASCII ELF name" % module)

    loads = [p for p in programs if p[0] == 1]
    if any(p[5] > p[6] or p[2] + p[5] > len(data) or p[3] + p[6] > (1 << 64)
           or (p[7] > 1 and (p[7] & (p[7] - 1) or (p[3] - p[2]) % p[7]))
           for p in loads):
        raise Unsound("%s has an invalid PT_LOAD segment" % module)

    def loaded(section):
        address, offset, size = section[3:6]
        overlaps = [p for p in loads if address < p[3] + p[6] and p[3] < address + size]
        matches = [p for p in overlaps if address >= p[3] and address + size <= p[3] + p[5]
                   and offset == p[2] + address - p[3]]
        if len(overlaps) != 1 or len(matches) != 1:
            raise Unsound("%s section is not uniquely mapped by PT_LOAD" % module)

    needed, versions, undefined = set(), set(), set()
    need_indices, definition_indices = set(), set()
    tags = {}
    selected = {}
    dynamic_symbols = 0
    dynamic_sections = 0
    for _, kind, _, address, offset, size, link, info, _, _ in sections:
        if kind in (6, 11, 0x6FFFFFFD, 0x6FFFFFFE) and offset + size > len(data):
            raise Unsound("%s has an out-of-bounds section" % module)
        if kind == 6:  # SHT_DYNAMIC: pairs of tag and value; tag 1 is DT_NEEDED
            dynamic_sections += 1
            selected.setdefault(kind, []).append((address, offset, size, link, info))
            loaded((0, kind, 0, address, offset, size))
            if (len(dynamic_programs) != 1 or
                    (dynamic_programs[0][2], dynamic_programs[0][3], dynamic_programs[0][5]) !=
                    (offset, address, size) or dynamic_programs[0][6] < size):
                raise Unsound("%s dynamic section does not match PT_DYNAMIC" % module)
            if size % 16:
                raise Unsound("%s has an invalid dynamic section" % module)
            terminated = False
            for at in range(offset, offset + size, 16):
                tag, value = struct.unpack_from("<qQ", data, at)
                if tag == 0:  # DT_NULL terminates the dynamic table
                    terminated = True
                    break
                if tag in (15, 17, 18, 19, 29, 35, 36, 37, 0x6ffffefb, 0x6ffffefc, 0x7ffffffd, 0x7fffffff):
                    # Search paths, REL/RELR, auditing and auxiliary/filter objects are unsupported.
                    raise Unsound("%s has unsupported dynamic tag %d" % (module, tag))
                if tag == 0x6ffffffb and value & ~1:  # DT_FLAGS_1: only DF_1_NOW is supported.
                    raise Unsound("%s has unsupported dynamic flags" % module)
                if tag in (2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 20, 23, 25, 26, 27, 28, 0x6ffffef5, 0x6ffffff0, 0x6ffffff9, 0x6ffffffb, 0x6ffffffc, 0x6ffffffd, 0x6ffffffe, 0x6fffffff):
                    if tag in tags:
                        raise Unsound("%s has duplicate dynamic table tags" % module)
                    tags[tag] = value
                if tag == 1:
                    needed.add(name(link, value))
            if not terminated:
                raise Unsound("%s has an unterminated dynamic section" % module)
        elif kind == 11:  # SHT_DYNSYM: conservatively check every undefined symbol name
            dynamic_symbols += 1
            selected.setdefault(kind, []).append((address, offset, size, link, info))
            loaded((0, kind, 0, address, offset, size))
            if offset + size > len(data) or size % 24 or link >= len(sections) or sections[link][1] != 3:
                raise Unsound("%s has an invalid dynamic symbol table" % module)
            for at in range(offset, offset + size, 24):
                symbol_name, _, _, shndx, _, _ = struct.unpack_from("<IBBHQQ", data, at)
                if shndx == 0 and symbol_name:
                    undefined.add(name(link, symbol_name))
        elif kind == 0x6FFFFFFD:  # SHT_GNU_verdef: definitions share the version-index namespace.
            selected.setdefault(kind, []).append((address, offset, size, link, info))
            loaded((0, kind, 0, address, offset, size))
            if not info or info > size // 20:
                raise Unsound("%s has invalid version definition count" % module)
            at = offset
            occupied = []

            def claim_definition(position, length):
                if (position < offset or position + length > offset + size or
                        any(position < end and start < position + length for start, end in occupied)):
                    raise Unsound("%s has invalid version definition records" % module)
                occupied.append((position, position + length))

            for definition_number in range(info):
                claim_definition(at, 20)
                version, _, index, aux_count, _, aux, following = struct.unpack_from("<HHHHIII", data, at)
                index &= 0x7fff
                if (version != 1 or not index or index in definition_indices or not aux_count or
                        aux < 20 or aux_count > size // 8 or
                        (definition_number + 1 < info and following < 20) or
                        (definition_number + 1 == info and following != 0)):
                    raise Unsound("%s has invalid version definitions" % module)
                definition_indices.add(index)
                aux_at = at + aux
                for aux_number in range(aux_count):
                    claim_definition(aux_at, 8)
                    definition_name, aux_following = struct.unpack_from("<II", data, aux_at)
                    name(link, definition_name)
                    if ((aux_number + 1 < aux_count and aux_following < 8) or
                            (aux_number + 1 == aux_count and aux_following != 0)):
                        raise Unsound("%s has invalid version definition auxiliaries" % module)
                    aux_at += aux_following
                at += following
        elif kind == 0x6FFFFFFE:  # SHT_GNU_verneed: for each library, the symbol versions asked of it
            selected.setdefault(kind, []).append((address, offset, size, link, info))
            loaded((0, kind, 0, address, offset, size))
            if info > size // 16:
                raise Unsound("%s has invalid version need count" % module)
            at = offset
            occupied = []

            def claim_version_record(position):
                if any(position < end and start < position + 16 for start, end in occupied):
                    raise Unsound("%s has overlapping version records" % module)
                occupied.append((position, position + 16))

            for version_index in range(info):
                if at < offset or at + 16 > offset + size:
                    raise Unsound("%s has invalid version needs" % module)
                claim_version_record(at)
                version, aux_count, provider_name, aux, following = struct.unpack_from("<HHIII", data, at)
                if (version != 1 or not aux_count or aux < 16 or aux_count > size // 16 or
                        (version_index + 1 < info and following < 16) or
                        (version_index + 1 == info and following != 0)):
                    raise Unsound("%s has invalid version needs" % module)
                provider = name(link, provider_name)
                aux_at = at + aux
                for aux_index in range(aux_count):
                    if aux_at < offset or aux_at + 16 > offset + size:
                        raise Unsound("%s has invalid version auxiliaries" % module)
                    claim_version_record(aux_at)
                    _, _, other, version_name, aux_following = struct.unpack_from("<IHHII", data, aux_at)
                    index = other & 0x7fff
                    if index < 2 or index in need_indices:
                        raise Unsound("%s has invalid version need indices" % module)
                    need_indices.add(index)
                    versions.add((provider, name(link, version_name)))
                    if ((aux_index + 1 < aux_count and aux_following < 16) or
                            (aux_index + 1 == aux_count and aux_following != 0)):
                        raise Unsound("%s has invalid version auxiliaries" % module)
                    aux_at += aux_following
                at += following
    if len(selected.get(6, [])) != 1 or len(selected.get(11, [])) != 1 or len(selected.get(0x6ffffffe, [])) != 1:
        raise Unsound("%s must have one loader-visible dynamic, symbol and version section" % module)
    definitions = selected.get(0x6ffffffd, [])
    if (len(definitions) > 1 or bool(definitions) != (0x6ffffffc in tags) or
            bool(definitions) != (0x6ffffffd in tags) or definition_indices & need_indices):
        raise Unsound("%s has inconsistent version definitions" % module)
    dynamic, symbols, verneed = (selected[k][0] for k in (6, 11, 0x6ffffffe))
    string_index = dynamic[3]
    if string_index >= len(sections) or sections[string_index][1] != 3:
        raise Unsound("%s has an invalid dynamic string table" % module)
    if definitions and (definitions[0][3] != string_index or tags[0x6ffffffc] != definitions[0][0]
                        or tags[0x6ffffffd] != definitions[0][4]):
        raise Unsound("%s loader version definitions do not match sections" % module)
    strings = sections[string_index]
    loaded(strings)
    if (symbols[3] != string_index or verneed[3] != string_index or
            tags.get(5) != strings[3] or tags.get(10) != strings[5] or
            tags.get(6) != symbols[0] or tags.get(11) != 24 or
            tags.get(0x6ffffffe) != verneed[0] or tags.get(0x6fffffff) != verneed[4]):
        raise Unsound("%s loader tables do not match sections" % module)
    # Init and fini functions must point into executable, file-backed segments.
    for tag in (12, 13):
        if tag in tags and tags[tag]:
            address = tags[tag]
            overlaps = [p for p in loads if p[3] <= address < p[3] + p[6]]
            if (len(overlaps) != 1 or not overlaps[0][1] & 1 or
                    address >= overlaps[0][3] + overlaps[0][5]):
                raise Unsound("%s has an invalid initialization function" % module)
    for address_tag, size_tag in ((25, 27), (26, 28)):
        if (address_tag in tags) != (size_tag in tags):
            raise Unsound("%s has incomplete initialization array tags" % module)
        if address_tag in tags:
            address, size = tags[address_tag], tags[size_tag]
            if size % 8:
                raise Unsound("%s has an invalid initialization array size" % module)
            if size:
                matches = [p for p in loads if address >= p[3] and address + size <= p[3] + p[5]]
                if len(matches) != 1:
                    raise Unsound("%s has an unmapped initialization array" % module)
                loaded((0, 0, 0, address, matches[0][2] + address - matches[0][3], size))
    # Inspect the tables the loader actually uses, not merely SHT_RELA sections.
    # REL and packed RELR are rejected above; supported 64-bit targets use RELA.
    rela = (7, 8, 9)
    plt = (23, 2, 20)
    ranges = []
    relative_count = tags.get(0x6ffffff9, 0)  # DT_RELACOUNT applies to the start of DT_RELA.
    if relative_count and (not all(tag in tags for tag in rela) or relative_count > tags[8] // 24):
        raise Unsound("%s has an invalid relative relocation count" % module)
    for group in (rela, plt):
        present = [tag in tags for tag in group]
        if any(present) and not all(present):
            raise Unsound("%s has incomplete relocation tags" % module)
        if not all(present):
            continue
        addr, length, encoding = (tags[tag] for tag in group)
        if encoding != (24 if group == rela else 7) or length % 24:
            raise Unsound("%s has unsupported relocation encoding" % module)
        if not length:
            continue
        candidates = [p for p in loads if addr >= p[3] and addr + length <= p[3] + p[5]]
        if len(candidates) != 1:
            raise Unsound("%s has an unmapped relocation table" % module)
        offset = candidates[0][2] + addr - candidates[0][3]
        loaded((0, 0, 0, addr, offset, length))
        if any(addr < end and start < addr + length for start, end in ranges):
            raise Unsound("%s has overlapping relocation tables" % module)
        ranges.append((addr, addr + length))
        for at in range(offset, offset + length, 24):
            target, info, _ = struct.unpack_from("<QQq", data, at)
            if group == rela and (at - offset) // 24 < relative_count:
                if info != {"aarch64": 1027, "x86_64": 8}[architecture]:
                    raise Unsound("%s has an invalid relative relocation prefix" % module)
            if info >> 32 >= symbols[2] // 24:
                raise Unsound("%s has an invalid relocation symbol index" % module)
            if info & 0xffffffff == {"aarch64": 1024, "x86_64": 5}[architecture]:
                raise Unsound("%s has unsupported COPY relocation" % module)
            kind = info & 0xffffffff
            # Admit only the dynamic relocations whose write sizes are known here.
            widths = {"aarch64": {0: 0, 257: 8, 1025: 8, 1026: 8, 1027: 8, 1031: 16},
                      "x86_64": {0: 0, 6: 8, 7: 8, 8: 8, 36: 16}}[architecture]
            if kind not in widths:
                raise Unsound("%s has unsupported relocation type %d" % (module, kind))
            width = widths[kind]
            if width:
                overlaps = [p for p in loads if target < p[3] + p[6] and p[3] < target + width]
                if (len(overlaps) != 1 or not (overlaps[0][1] & 2) or target < overlaps[0][3]
                        or target + width > overlaps[0][3] + overlaps[0][6]):
                    raise Unsound("%s has an invalid relocation target" % module)
    address = tags.get(0x6ffffff0)  # DT_VERSYM has one halfword per dynamic symbol.
    size = symbols[2] // 24 * 2
    candidates = [p for p in loads if address is not None and address >= p[3] and address + size <= p[3] + p[5]]
    if len(candidates) != 1:
        raise Unsound("%s has an unmapped symbol version table" % module)
    p = candidates[0]
    offset = p[2] + address - p[3]
    loaded((0, 0, 0, address, offset, size))
    for i in range(symbols[2] // 24):
        index, = struct.unpack_from("<H", data, offset + 2 * i)
        shndx, = struct.unpack_from("<H", data, symbols[1] + 24 * i + 6)
        if ((index & 0x7fff) > 1 and
                (index & 0x7fff) not in (need_indices if shndx == 0 else definition_indices)):
            raise Unsound("%s has an unknown symbol version index" % module)
    if 4 not in tags and 0x6ffffef5 not in tags:
        raise Unsound("%s has no loader hash table" % module)
    if 4 in tags:  # DT_HASH: nchain is the loader's dynamic symbol count.
        address = tags[4]
        candidates = [p for p in loads if address >= p[3] and address + 8 <= p[3] + p[5]]
        if len(candidates) != 1:
            raise Unsound("%s has an unmapped ELF hash table" % module)
        p = candidates[0]
        offset = p[2] + address - p[3]
        buckets, chains = struct.unpack_from("<II", data, offset)
        size = 8 + 4 * (buckets + chains)
        loaded((0, 5, 0, address, offset, size))
        if not buckets or chains != symbols[2] // 24:
            raise Unsound("%s ELF hash symbol count does not match section" % module)
        entries = struct.unpack_from("<%dI" % (buckets + chains), data, offset + 8)
        if any(entry >= chains for entry in entries):
            raise Unsound("%s has an invalid ELF hash index" % module)
        # A loader follows chains until STN_UNDEF (zero). Reject cycles even
        # when every individual index is in range.
        finished = {0}
        for bucket_number, bucket in enumerate(entries[:buckets]):
            path = set()
            index = bucket
            while index not in finished:
                if index in path:
                    raise Unsound("%s has a cyclic ELF hash chain" % module)
                path.add(index)
                symbol_name, = struct.unpack_from("<I", data, symbols[1] + index * 24)
                hashed = 0
                for byte in name(string_index, symbol_name).encode("ascii"):
                    hashed = (hashed << 4) + byte
                    high = hashed & 0xf0000000
                    if high:
                        hashed ^= high >> 24
                    hashed &= ~high
                if hashed % buckets != bucket_number:
                    raise Unsound("%s has inconsistent ELF hash lookup metadata" % module)
                index = entries[buckets + index]
            if index != 0:
                raise Unsound("%s has overlapping ELF hash chains" % module)
            finished.update(path)
        # Every externally visible definition must be reachable by SysV lookup.
        for index in range(1, chains):
            symbol_name, info, visibility, shndx, _, _ = struct.unpack_from(
                "<IBBHQQ", data, symbols[1] + index * 24)
            if (symbol_name and shndx and info >> 4 in (1, 2, 10) and
                    visibility & 3 in (0, 3) and index not in finished):
                raise Unsound("%s has an unindexed ELF hash definition" % module)
    if 0x6ffffef5 in tags:  # DT_GNU_HASH: buckets and terminated chains bound hashed symbols.
        address = tags[0x6ffffef5]
        candidates = [p for p in loads if address >= p[3] and address + 16 <= p[3] + p[5]]
        if len(candidates) != 1:
            raise Unsound("%s has an unmapped GNU hash table" % module)
        p = candidates[0]
        offset = p[2] + address - p[3]
        buckets, first, bloom_size, bloom_shift = struct.unpack_from("<4I", data, offset)
        count = symbols[2] // 24
        if not buckets or not bloom_size or bloom_size & (bloom_size - 1) or bloom_shift >= 32 or first > count:
            raise Unsound("%s has an invalid GNU hash header" % module)
        size = 16 + 8 * bloom_size + 4 * buckets + 4 * (count - first)
        loaded((0, 0, 0, address, offset, size))
        bucket_at = offset + 16 + 8 * bloom_size
        chain_at = bucket_at + 4 * buckets
        starts = []
        for i in range(buckets):
            index, = struct.unpack_from("<I", data, bucket_at + 4 * i)
            if index:
                if index < first or index >= count:
                    raise Unsound("%s has an invalid GNU hash bucket" % module)
                starts.append((index, i))
        starts.sort()
        if (starts and starts[0][0] != first) or (not starts and first != count):
            raise Unsound("%s GNU hash does not cover its symbol range" % module)
        for i, (start, bucket) in enumerate(starts):
            end = starts[i + 1][0] if i + 1 < len(starts) else count
            if start >= end:
                raise Unsound("%s has overlapping GNU hash buckets" % module)
            for index in range(start, end):
                value, = struct.unpack_from("<I", data, chain_at + 4 * (index - first))
                if bool(value & 1) != (index == end - 1):
                    raise Unsound("%s has an invalid GNU hash chain boundary" % module)
                symbol_name, = struct.unpack_from("<I", data, symbols[1] + index * 24)
                symbol = name(string_index, symbol_name).encode("ascii")
                hashed = 5381
                for byte in symbol:
                    hashed = (hashed * 33 + byte) & 0xffffffff
                bloom, = struct.unpack_from("<Q", data, offset + 16 + 8 * ((hashed // 64) % bloom_size))
                mask = (1 << (hashed % 64)) | (1 << ((hashed >> bloom_shift) % 64))
                if (hashed % buckets != bucket or (value & ~1) != (hashed & ~1) or bloom & mask != mask):
                    raise Unsound("%s has inconsistent GNU hash lookup metadata" % module)
    # Conservative subset of pinned auditwheel aarch64 policy through manylinux_2_35.
    # Newer glibc symbol sets require a fresh policy and loader review.
    glibc_allowed = {"GLIBC_2.0", "GLIBC_2.17", "GLIBC_2.18"} | {
        "GLIBC_2.%d" % n for n in range(22, 36)
    }
    gcc_allowed = {"GCC_3.0", "GCC_3.3", "GCC_4.2.0"}
    glibc_providers = (LINUX_ALLOWED - {"libgcc_s.so.1"}) | {
        "ld-linux-aarch64.so.1", "ld-linux-x86-64.so.2"
    }
    unexpected = sorted("%s:%s" % (lib, v) for lib, v in versions
                        if not (lib in glibc_providers and architecture == "aarch64" and v in glibc_allowed)
                        and not (lib in glibc_providers and architecture == "x86_64" and re.fullmatch(r"GLIBC_\d+\.\d+(?:\.\d+)?", v))
                        and not (architecture == "aarch64" and lib == "libgcc_s.so.1" and v in gcc_allowed))
    if unexpected:
        raise Unsound("%s needs unsupported symbol versions: %s" % (module, ", ".join(unexpected)))
    glibc = [(int(m.group(1)), int(m.group(2))) for m in (re.fullmatch(r"GLIBC_(\d+)\.(\d+)(\.\d+)?", v) for _, v in versions) if m]
    if not glibc:
        raise Unsound("%s asks for no GLIBC symbol version: not linked against glibc" % module)
    if dynamic_symbols != 1 or dynamic_sections != 1:
        raise Unsound("%s must have one dynamic section and one dynamic symbol table" % module)
    # auditwheel policy 957233d: libc/libm/libpthread blacklist through 2.17.
    # Check names without assigning a provider, so ambiguous imports fail closed.
    old_glibc_blacklist = {"__cxa_thread_atexit_impl", "__issignaling", "__issignalingf", "__issignalingl",
                           "pthread_getattr_default_np", "pthread_setattr_default_np"}
    banned = sorted(undefined & old_glibc_blacklist)
    if max(glibc) < (2, 24) and banned:
        raise Unsound("%s has symbols blacklisted for its manylinux floor: %s" % (module, ", ".join(banned)))
    loader = {"aarch64": "ld-linux-aarch64.so.1", "x86_64": "ld-linux-x86-64.so.2"}[architecture]
    other = sorted(needed - LINUX_ALLOWED - {loader})
    if other:
        raise Unsound("%s needs libraries a manylinux wheel may not need: %s" % (module, ", ".join(other)))
    return max(max(glibc), (2, 17)) if architecture == "aarch64" else max(glibc), sorted(needed)


def macos_target(module):
    """The deployment target in the Mach-O file's LC_BUILD_VERSION, for a thin 64-bit little-endian file."""
    with open(module, "rb") as f:
        data = f.read()
    if data[:4] != b"\xcf\xfa\xed\xfe":
        raise Unsound("%s is not a thin 64-bit Mach-O file" % module)
    cputype, commands = struct.unpack_from("<I", data, 4)[0], struct.unpack_from("<I", data, 16)[0]
    if cputype != 0x0100000C:
        raise Unsound("%s is not built for arm64" % module)
    at = 32
    for _ in range(commands):
        command, size = struct.unpack_from("<II", data, at)
        if command == 0x32:  # LC_BUILD_VERSION: platform, minos, sdk, ntools
            target, minos = struct.unpack_from("<II", data, at + 8)
            if target != 1:
                raise Unsound("%s is built for platform %d, not macOS" % (module, target))
            return (minos >> 16, (minos >> 8) & 0xFF)
        at += size
    raise Unsound("%s has no LC_BUILD_VERSION" % module)


def platform_tag(module):
    """Determine a distributable wheel tag from the native module and host."""
    machine = platform.machine()
    if sys.platform.startswith("linux"):
        if machine == "x86_64":
            raise Unsound("Linux x86_64 wheel distribution is not verified")
        if machine != "aarch64":
            raise Unsound("unsupported Linux wheel architecture: %s" % machine)
        (major, minor), needed = linux_floor(module, machine)
        print("glibc floor %d.%d; needs %s" % (major, minor, ", ".join(needed)), flush=True)
        return "manylinux_%d_%d_%s" % (major, minor, machine)
    if sys.platform == "darwin":
        if machine != "arm64":
            raise Unsound("a wheel for others is built here for macOS arm64 only, and this is %s" % machine)
        found = macos_target(module)
        if found != MACOS_TARGET:
            raise Unsound("the module is built for macOS %d.%d, and %d.%d was asked for" % (found + MACOS_TARGET))
        print("macOS deployment target %d.%d" % found, flush=True)
        return "macosx_%d_%d_arm64" % MACOS_TARGET
    raise Unsound("no wheel is built on %s" % sys.platform)


def local_tag():
    """The tag of a wheel built from the source distribution, for the machine and the interpreter that build it."""
    if sys.platform == "win32":
        raise Unsound("the module is not built for Windows")
    return re.sub(r"[-.]", "_", sysconfig.get_platform())


def record_line(name, data):
    digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
    return "%s,sha256=%s,%d" % (name, digest, len(data))


def write_wheel(module, tag, out):
    v = version()
    info = "%s-%s.dist-info" % (DISTRIBUTION, v)
    with open(module, "rb") as f:
        library = f.read()
    with open(os.path.join(ROOT, "LICENSE"), "rb") as f:
        license_text = f.read()
    wheel = "\n".join([
        "Wheel-Version: 1.0",
        "Generator: scripts/python_wheel.py",
        "Root-Is-Purelib: false",
        "Tag: %s-%s-%s" % (PYTHON_TAG, ABI_TAG, tag),
        "",
    ]).encode()
    files = {
        MODULE: library,
        info + "/METADATA": metadata(),
        info + "/WHEEL": wheel,
        info + "/licenses/LICENSE": license_text,
    }
    record = info + "/RECORD"
    files[record] = ("\n".join([record_line(name, files[name]) for name in sorted(files)] + [record + ",,", ""])).encode()
    os.makedirs(out, exist_ok=True)
    path = os.path.join(out, "%s-%s-%s-%s-%s.whl" % (DISTRIBUTION, v, PYTHON_TAG, ABI_TAG, tag))
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in sorted(files):
            entry = zipfile.ZipInfo(name, FIXED_TIME)
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.create_system = 3  # Unix, whatever system writes it
            entry.external_attr = (0o100755 if name == MODULE else 0o100644) << 16
            z.writestr(entry, files[name])
    return path


def check_wheel(path):
    """Reads a wheel back: every file is in RECORD with its hash and size, and nothing else is in the archive."""
    with zipfile.ZipFile(path) as z:
        names = z.namelist()
        records = [n for n in names if n.endswith(".dist-info/RECORD")]
        if len(records) != 1:
            raise Unsound("%s has %d RECORD files" % (path, len(records)))
        listed = {}
        for line in z.read(records[0]).decode().splitlines():
            name, digest, size = line.rsplit(",", 2)
            listed[name] = (digest, size)
        if sorted(listed) != sorted(names):
            raise Unsound("%s: RECORD lists %s and the archive holds %s" % (path, sorted(listed), sorted(names)))
        for name in names:
            if name != records[0] and record_line(name, z.read(name)) != "%s,%s,%s" % ((name,) + listed[name]):
                raise Unsound("%s: %s is not what RECORD says" % (path, name))
        if MODULE not in names:
            raise Unsound("%s holds no %s" % (path, MODULE))
        return [(name, z.getinfo(name).file_size) for name in names]


def source_files():
    """The files of the source distribution, as paths under ROOT with forward slashes, sorted."""
    if os.path.exists(os.path.join(ROOT, ".git")):
        listed = subprocess.run(["git", "ls-files", "-z", "--"] + SOURCES, cwd=ROOT, stdout=subprocess.PIPE)
        if listed.returncode != 0:
            raise Unsound("git ls-files failed")
        names = [n for n in listed.stdout.decode().split("\0") if n]
    else:
        names = []
        for source in SOURCES:
            path = os.path.join(ROOT, source)
            if os.path.isfile(path):
                names.append(source)
            for directory, directories, files in os.walk(path):
                directories[:] = [d for d in directories if d != "__pycache__"]
                names += [os.path.relpath(os.path.join(directory, f), ROOT).replace(os.sep, "/") for f in files]
    missing = [s for s in SOURCES if not any(n == s or n.startswith(s + "/") for n in names)]
    if missing:
        raise Unsound("the source distribution would lack %s" % ", ".join(missing))
    return sorted(names)


def write_sdist(out):
    base = "%s-%s" % (DISTRIBUTION, version())
    files = {"PKG-INFO": metadata(), "pyproject.toml": PYPROJECT.encode()}
    for name in source_files():
        with open(os.path.join(ROOT, name), "rb") as f:
            files[name] = f.read()
    os.makedirs(out, exist_ok=True)
    path = os.path.join(out, base + ".tar.gz")
    with open(path, "wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, compresslevel=9, mtime=0) as packed:
            with tarfile.open(fileobj=packed, mode="w", format=tarfile.PAX_FORMAT) as archive:
                for name in sorted(files):
                    entry = tarfile.TarInfo(base + "/" + name)
                    entry.size, entry.mtime, entry.mode = len(files[name]), FIXED_SECONDS, 0o644
                    archive.addfile(entry, io.BytesIO(files[name]))
    return path


def check_sdist(path):
    """Reads a source distribution back: one directory, regular files only, the metadata and every source in it."""
    base = os.path.basename(path)[:-len(".tar.gz")]
    with tarfile.open(path, "r:gz") as archive:
        members = archive.getmembers()
        for member in members:
            if not member.isfile() or not member.name.startswith(base + "/") or ".." in member.name.split("/"):
                raise Unsound("%s: %s is not a regular file under %s/" % (path, member.name, base))
        names = [m.name[len(base) + 1:] for m in members]
        for wanted in ["PKG-INFO", "pyproject.toml"] + [s for s in SOURCES if s != "rust/crates"] + [README]:
            if wanted not in names:
                raise Unsound("%s holds no %s" % (path, wanted))
        return [(m.name, m.size) for m in members]


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def report(path, contents):
    print("%s  %s  (%d bytes, %d files)" % (sha256(path), os.path.basename(path), os.path.getsize(path), len(contents)))
    for name, size in contents:
        print("    %10d  %s" % (size, name))
    sys.stdout.flush()


def check(path):
    return check_wheel(path) if path.endswith(".whl") else check_sdist(path)


# The build backend of the source distribution (PEP 517). pip calls these with the unpacked distribution as the
# current directory, and ROOT is that directory.

def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    return os.path.basename(write_wheel(built_module("cargo", False), local_tag(), wheel_directory))


def build_sdist(sdist_directory, config_settings=None):
    return os.path.basename(write_sdist(sdist_directory))


def run(command, **kw):
    print("+ " + " ".join(command), flush=True)
    return subprocess.run(command, **kw).returncode == 0


def installed_tests(wheel, work, label, environment):
    """Installs one wheel into a new virtual environment and runs the module's tests there, outside the checkout."""
    venv, away = os.path.join(work, label + "-venv"), os.path.join(work, label + "-tests")
    python = os.path.join(venv, "bin", "python")
    os.makedirs(away)
    shutil.copy(os.path.join(ROOT, TESTS), away)
    where = "import pydostoevsky, sys; print(pydostoevsky.__file__); sys.exit(0 if sys.prefix in pydostoevsky.__file__ else 1)"
    if not (run([sys.executable, "-m", "venv", venv])
            and run([python, "-m", "pip", "--version"])
            and run([python, "-m", "pip", "install", "--no-index", "--no-deps", "--disable-pip-version-check", wheel], env=environment)
            and run([python, "-c", where], cwd=away, env=environment)):
        raise Unsound("the wheel %s could not be installed and found (%s)" % (os.path.basename(wheel), label))
    print("== the tests against the installed module (%s), Python %s" % (label, sys.version.split()[0]), flush=True)
    if not run([python, "-m", "unittest", "discover", "-s", away, "-p", "test_*.py", "-v"], cwd=away, env=environment):
        raise Unsound("the tests failed against the installed module (%s)" % label)


def test(out):
    v = version()
    wheels = [f for f in sorted(os.listdir(out)) if f.startswith("%s-%s-" % (DISTRIBUTION, v)) and f.endswith(".whl")]
    if len(wheels) != 1:
        raise Unsound("%s wants one wheel of %s: run `wheel` first" % (out, v))
    environment = {k: w for k, w in os.environ.items() if k not in ("PYTHONPATH", "PYTHONHOME")}
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    work = tempfile.mkdtemp(prefix="dostoevsky-wheel-test.")
    try:
        installed_tests(os.path.join(out, wheels[0]), work, "wheel", environment)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cargo", default="cargo")
    parser.add_argument("--out", default=os.path.join(ROOT, "dist", "python"))
    parser.add_argument("--online", action="store_true", help="let cargo use the network (the default is --offline)")
    parser.add_argument("action", choices=["build", "wheel", "sdist", "check", "test"])
    parser.add_argument("file", nargs="?", help="for check: the wheel or the source distribution")
    args = parser.parse_args()
    if sys.version_info < (3, 10):
        print("python_wheel.py: wants Python 3.10 or later, and %s is %s" % (sys.executable, sys.version.split()[0]), file=sys.stderr)
        return 1
    try:
        if args.action == "check":
            if not args.file:
                parser.error("check wants a file")
            report(args.file, check(args.file))
        elif args.action == "test":
            test(args.out)
        else:
            if args.action in ("build", "wheel"):
                module = built_module(args.cargo, not args.online)
                path = write_wheel(module, platform_tag(module), args.out)
                report(path, check_wheel(path))
            if args.action in ("build", "sdist"):
                path = write_sdist(args.out)
                report(path, check_sdist(path))
        return 0
    except Unsound as e:
        print("python_wheel.py: %s" % e, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
