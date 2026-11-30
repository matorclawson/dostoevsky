#!/usr/bin/env python3
"""Builds release binaries of the Rust workspace and copies each to a directory, from the path Cargo reports for it.

  cargo_built.py --into DIR NAME...        writes DIR/NAME-rust for every NAME

Where Cargo puts what it builds is its configuration's business: a target directory set in a file, in the environment
or on the command line. This asks Cargo, with --message-format=json, and takes the executable it names.
Exit status: 0 every binary was built and copied, 1 otherwise.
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
    parser.add_argument("names", nargs="+")
    args = parser.parse_args()
    command = [args.cargo, "build", "--release", "--message-format=json"]
    for name in args.names:
        command += ["--bin", name]
    done = subprocess.run(command, cwd=os.path.join(ROOT, "rust"), stdout=subprocess.PIPE)
    if done.returncode != 0:
        return 1
    built = {}
    for line in done.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and message.get("executable") and "bin" in message["target"]["kind"]:
            built.setdefault(message["target"]["name"], []).append(message["executable"])
    os.makedirs(args.into, exist_ok=True)
    for name in args.names:
        if len(built.get(name, [])) != 1:
            print("cargo_built.py: cargo reported %d binaries named %s" % (len(built.get(name, [])), name), file=sys.stderr)
            return 1
        shutil.copy2(built[name][0], os.path.join(args.into, name + "-rust"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
