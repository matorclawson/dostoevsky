#!/usr/bin/env python3
"""Lays out the npm package of the WebAssembly module in a directory, ready for `npm pack`.

  wasm_package_staged.py --into DIR --module FILE

FILE is the module `cargo build --release --target wasm32-unknown-unknown --package dostoevsky-wasm` built. The
directory gets what the package's `files` list names and nothing else:

  package.json  index.mjs  index.d.mts  node.mjs  node.d.mts  README.md  LICENSE  dostoevsky_wasm.wasm

Nothing is downloaded, nothing is published and no name is taken anywhere: the package is marked private until
its name on a registry is decided. Exit status: 0 the directory is laid out, 1 otherwise.
"""
import argparse
import json
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PACKAGE = os.path.join(ROOT, "rust", "crates", "dostoevsky-wasm")
PLAIN = ("package.json", "index.mjs", "index.d.mts", "node.mjs", "node.d.mts", "README.md", "LICENSE")
MAGIC = b"\x00asm\x01\x00\x00\x00"


def fail(message):
    print("wasm_package_staged: " + message, file=sys.stderr)
    return 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--into", required=True)
    parser.add_argument("--module", required=True)
    args = parser.parse_args()

    if not os.path.isfile(args.module):
        return fail("%s is not there" % args.module)
    with open(args.module, "rb") as f:
        if f.read(len(MAGIC)) != MAGIC:
            return fail("%s is not a WebAssembly module of version 1" % args.module)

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
    shutil.copyfile(args.module, os.path.join(args.into, "dostoevsky_wasm.wasm"))
    os.chmod(os.path.join(args.into, "dostoevsky_wasm.wasm"), 0o644)
    return 0


if __name__ == "__main__":
    sys.exit(main())
