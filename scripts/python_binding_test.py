#!/usr/bin/env python3
"""Builds the Python binding of the Rust engine, runs its tests, and on Linux compares it with the Go engine.

  python_binding_test.py [--cargo CARGO] [--go GO] [--receipt FILE]

The binding is built twice, into two directories under .dev/python: `plain`, as it is shipped, and `seam`, with the
feature that lets a test fix the engine's clock and random source. The tests (rust/crates/dostoevsky-py/tests) run
against each. The comparison with the Go engine (scripts/python_binding_compare.py) uses the second, and runs on
Linux only, as scripts/differential.py does; elsewhere a line that begins NOT RUN says so.

The build uses the profile `addon` of rust/Cargo.toml: a release build whose library is not stripped, because the
loader of macOS 27 refuses the library a release build strips.

The interpreter that runs this script is the one that runs the tests: Python 3.10 or later.
Exit status: 0 everything that ran passed, 1 otherwise.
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
MODULE = "dostoevsky_engine.abi3.so"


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
    parser.add_argument("--go", default="go")
    parser.add_argument("--receipt", help="write the counts of the comparison with the Go engine to this file, as JSON")
    args = parser.parse_args()
    if sys.version_info < (3, 10):
        print("python_binding_test.py: wants Python 3.10 or later, and %s is %s" % (sys.executable, sys.version.split()[0]), file=sys.stderr)
        return 1
    environment = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    for variant, features in (("plain", ""), ("seam", "seam")):
        into = os.path.join(ROOT, ".dev", "python", variant)
        if not build(args.cargo, features, into):
            return 1
        print("== the tests against the %s build, Python %s" % (variant, sys.version.split()[0]), flush=True)
        tests = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", TESTS, "-p", "test_*.py", "-v"],
                               env=dict(environment, PYTHONPATH=into), cwd=ROOT)
        if tests.returncode != 0:
            return 1
    if not sys.platform.startswith("linux"):
        print("NOT RUN: the comparison with the Go engine. It runs on Linux only, and this is %s." % sys.platform)
        return 0
    driver = os.path.join(ROOT, ".dev", "bin", "dost-conform")
    os.makedirs(os.path.dirname(driver), exist_ok=True)
    if subprocess.run([args.go, "build", "-o", driver, "./cmd/dost-conform"], cwd=ROOT, env=dict(environment, CGO_ENABLED="0")).returncode != 0:
        return 1
    print("== the binding against the Go engine", flush=True)
    command = [sys.executable, os.path.join(ROOT, "scripts", "python_binding_compare.py"), "--go-driver", driver, "--module-dir", into]
    if args.receipt:
        command += ["--receipt", args.receipt]
    return 0 if subprocess.run(command, cwd=ROOT, env=environment).returncode == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
