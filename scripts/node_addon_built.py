#!/usr/bin/env python3
"""Builds the Node addon of the Rust workspace and copies it to a directory as dostoevsky.node.

  node_addon_built.py --into DIR [--features test-seam] [--offline]

Node loads an addon from a file whose name ends in .node; Cargo names the library for the system it builds on.
Where Cargo puts it is its configuration's business, so this asks Cargo, with --message-format=json, and takes
the library it names. The build uses the profile `addon` of rust/Cargo.toml: a release build whose library is not
stripped, because the loader of macOS 27 refuses a stripped one. Exit status: 0 the addon was built and copied,
1 otherwise.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cargo", default="cargo")
    parser.add_argument("--into", required=True)
    parser.add_argument("--features", help="features of the addon's crate, as cargo takes them")
    parser.add_argument("--offline", action="store_true", help="build without network access using cached or vendored crates")
    args = parser.parse_args()
    command = [args.cargo, "build", "--locked", "--profile", "addon", "--message-format=json", "--package", "dostoevsky-node"]
    if args.offline:
        command.append("--offline")
    if args.features:
        command += ["--features", args.features]
    done = subprocess.run(command, cwd=os.path.join(ROOT, "rust"), stdout=subprocess.PIPE)
    if done.returncode != 0:
        return 1
    libraries = []
    for line in done.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and "cdylib" in message["target"]["kind"]:
            libraries += [f for f in message["filenames"] if f.endswith((".so", ".dylib"))]
    if len(libraries) != 1:
        print("node_addon_built: cargo named %d libraries for the addon, one was expected" % len(libraries), file=sys.stderr)
        return 1
    os.makedirs(args.into, exist_ok=True)
    # Copied under another name and renamed, so that a Node process never loads half a file.
    staged = os.path.join(args.into, "dostoevsky.node.new")
    shutil.copyfile(libraries[0], staged)
    os.replace(staged, os.path.join(args.into, "dostoevsky.node"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
