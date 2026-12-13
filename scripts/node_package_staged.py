#!/usr/bin/env python3
"""Lays out the npm package of the Node addon in a directory, ready for `npm pack`.

  node_package_staged.py --into DIR --addon SYSTEM=FILE [--addon SYSTEM=FILE ...]

SYSTEM is what Node calls the system the library was built for: its `process.platform`, a dash, its
`process.arch` (linux-arm64, darwin-arm64). FILE is a library scripts/node_addon_built.py built there, without
the test seam. The directory gets what the package's `files` list names and nothing else:

  package.json  index.js  index.d.ts  README.md  LICENSE
  prebuilds/SYSTEM/dostoevsky.node        one for each --addon

Nothing is downloaded, nothing is published and no name is taken anywhere: the package is marked private until
its name on a registry is decided. Exit status: 0 the directory is laid out, 1 otherwise.
"""
import argparse
import json
import os
import re
import shutil
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PACKAGE = os.path.join(ROOT, "rust", "crates", "dostoevsky-node")
PLAIN = ("package.json", "index.js", "index.d.ts", "README.md", "LICENSE")
SYSTEM = re.compile(r"^[a-z0-9]+-[a-z0-9_]+$")


def fail(message):
    print("node_package_staged: " + message, file=sys.stderr)
    return 1


def linux_machine_matches(system, path):
    """Verify the ELF machine before assigning a Linux prebuild directory."""
    machines = {"linux-x64": 62, "linux-arm64": 183}
    if system not in machines:
        return False
    with open(path, "rb") as f:
        header = f.read(20)
    return (len(header) == 20 and header[:6] == b"\x7fELF\x02\x01"
            and struct.unpack_from("<H", header, 18)[0] == machines[system])


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--into", required=True)
    parser.add_argument("--addon", action="append", default=[], metavar="SYSTEM=FILE")
    args = parser.parse_args()

    addons = {}
    for given in args.addon:
        system, equals, path = given.partition("=")
        if not equals or not SYSTEM.match(system):
            return fail("--addon takes SYSTEM=FILE with SYSTEM like linux-arm64, not %r" % given)
        if system in addons:
            return fail("two libraries for %s" % system)
        if not os.path.isfile(path) or os.path.getsize(path) == 0:
            return fail("%s is not a library: no such file, or an empty one" % path)
        if system.startswith("linux-") and not linux_machine_matches(system, path):
            return fail("%s is not a matching 64-bit little-endian ELF library for %s" % (path, system))
        addons[system] = path
    if not addons:
        return fail("a package without a library loads nowhere: give one --addon at least")

    with open(os.path.join(PACKAGE, "package.json")) as f:
        package = json.load(f)
    with open(os.path.join(ROOT, "VERSION")) as f:
        version = f.read().strip()
    if package.get("version") != version:
        return fail("package.json says version %s and VERSION says %s" % (package.get("version"), version))
    for forbidden in ("dependencies", "optionalDependencies", "peerDependencies", "bundleDependencies"):
        if package.get(forbidden):
            return fail("package.json has %s; the package depends on nothing" % forbidden)
    for script in ("preinstall", "install", "postinstall", "prepare", "prepack", "postpack"):
        if script in package.get("scripts", {}):
            return fail("package.json has a %s script; nothing runs when the package is installed or packed" % script)

    if os.path.exists(args.into) and os.listdir(args.into):
        return fail("%s is not empty" % args.into)
    os.makedirs(args.into, exist_ok=True)
    for name in PLAIN:
        shutil.copyfile(os.path.join(PACKAGE, name), os.path.join(args.into, name))
    for system, path in sorted(addons.items()):
        into = os.path.join(args.into, "prebuilds", system)
        os.makedirs(into)
        shutil.copyfile(path, os.path.join(into, "dostoevsky.node"))
        os.chmod(os.path.join(into, "dostoevsky.node"), 0o644)
    return 0


if __name__ == "__main__":
    sys.exit(main())
