#!/usr/bin/env python3
"""Build the plain, seam and sdk18 Python bindings and run their tests.

  python_binding_test.py [--cargo CARGO]

Uses the interpreter running this script (Python 3.10 or later). Exit 0 if every variant passes.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TESTS = os.path.join(ROOT, "rust", "crates", "dostoevsky-py", "tests")
# One file serves every Python from 3.10 on: the name says the stable ABI.
MODULE = "pydostoevsky.abi3.so"


def build(cargo, features, into):
    """Builds the library and copies it, from the path Cargo reports for it, to `into` under the module's name."""
    command = [cargo, "build", "--profile", "addon", "--message-format=json", "-p", "dostoevsky-py"]
    if features:
        command += ["--features", features]
    done = subprocess.run(command, cwd=os.path.join(ROOT, "rust"), stdout=subprocess.PIPE)
    if done.returncode != 0:
        return False
    built = []
    for line in done.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and message["target"]["name"] == "dostoevsky_py" and "cdylib" in message["target"]["kind"]:
            built += [f for f in message["filenames"] if f.endswith((".so", ".dylib"))]
    if len(built) != 1:
        print("python_binding_test.py: cargo reported %d libraries for dostoevsky-py: %s" % (len(built), built), file=sys.stderr)
        return False
    shutil.rmtree(into, ignore_errors=True)
    os.makedirs(into)
    shutil.copy2(built[0], os.path.join(into, MODULE))
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cargo", default="cargo")
    args = parser.parse_args()
    if sys.version_info < (3, 10):
        print("python_binding_test.py: wants Python 3.10 or later, and %s is %s" % (sys.executable, sys.version.split()[0]), file=sys.stderr)
        return 1
    environment = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    for variant, features in (("plain", ""), ("seam", "seam"), ("sdk18", "sdk18,bundle")):
        into = os.path.join(ROOT, ".dev", "python", variant)
        if not build(args.cargo, features, into):
            return 1
        print("== the tests against the %s build, Python %s" % (variant, sys.version.split()[0]), flush=True)
        tests = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", TESTS, "-p", "test_*.py", "-v"],
                               env=dict(environment, PYTHONPATH=into), cwd=ROOT)
        if tests.returncode != 0:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
