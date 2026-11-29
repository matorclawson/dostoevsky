#!/usr/bin/env python3
"""Checks why each `compile_fail` example in the core crate's documentation fails to compile.

rustdoc accepts such an example when it fails for any reason, a misspelt name included. Each example's first line
names the private item it calls ("// private: NAME"). This builds the examples as one test file and requires, for each
example on its own, exactly one error inside its lines, that the error is E0603 (a private function) or E0624 (a
private method), and that it says NAME is private. It prints one line for each example and exits 0 only if every one
holds and the build has no other error.

Run it from the repository root. It writes one new file into the crate's tests directory, under a name nothing else
has, and removes that file again. It refuses to start while a file of an earlier run is there.
"""
import glob
import json
import os
import re
import subprocess
import sys
import tempfile

CRATE = os.path.join("rust", "crates", "dostoevsky-core")
TESTS = os.path.join(CRATE, "tests")
PREFIX = "zz_private_calls_"


def main():
    left = glob.glob(os.path.join(TESTS, PREFIX + "*"))
    if left:
        print("refusing to run: %s is there, and this script did not just make it" % ", ".join(sorted(left)))
        return 2
    source = open(os.path.join(CRATE, "src", "lib.rs")).read()
    blocks = re.findall(r"//! ```compile_fail\n(.*?)//! ```\n", source, re.S)
    lines, examples = ["#![allow(unused)]"], []
    for i, block in enumerate(blocks):
        body = [line[4:] if line.startswith("//! ") else line[3:] for line in block.rstrip("\n").split("\n")]
        named = re.fullmatch(r"// private: (\w+)", body[0])
        if not named:
            print("example %d does not begin with the private item it calls" % (i + 1))
            return 1
        text = "\n".join(body[1:])
        if text.lstrip().startswith("fn "):
            text = re.sub(r"fn (\w+)\(", lambda m: "fn %s_%d(" % (m.group(1), i), text, count=1)
        else:
            text = "fn top_%d() {\n%s\n}" % (i, text)
        first = len(lines) + 1
        lines.extend(text.split("\n"))
        examples.append((named.group(1), first, len(lines)))
    # A new file under a name of its own: nothing that was there before is opened, cut or removed.
    handle, probe = tempfile.mkstemp(prefix=PREFIX, suffix=".rs", dir=TESTS)
    try:
        with os.fdopen(handle, "w") as f:
            f.write("\n".join(lines) + "\n")
        target = os.path.splitext(os.path.basename(probe))[0]
        # From inside rust/, where the workspace's own settings say where build output goes.
        built = subprocess.run(["cargo", "build", "--locked", "--message-format=json", "-p", "dostoevsky-core", "--test", target],
                               cwd="rust", capture_output=True, text=True)
    finally:
        os.remove(probe)
    errors = []
    for line in built.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        m = message.get("message") or {}
        if message.get("reason") != "compiler-message" or m.get("level") != "error":
            continue
        spans = [s for s in m.get("spans", []) if s.get("is_primary") and os.path.basename(s.get("file_name", "")) == os.path.basename(probe)]
        errors.append(((m.get("code") or {}).get("code"), m.get("message", ""), spans[0]["line_start"] if spans else None))
    failed = 0
    claimed = set()
    for number, (name, first, last) in enumerate(examples, 1):
        mine = [e for e in errors if e[2] is not None and first <= e[2] <= last]
        claimed.update(id(e) for e in mine)
        good = len(mine) == 1 and mine[0][0] in ("E0603", "E0624") and ("`%s` is private" % name) in mine[0][1]
        failed += not good
        said = "; ".join("%s %s" % (code, text) for code, text, _ in mine) or "no error"
        print("%s  example %d, `%s`: %s" % ("ok  " if good else "FAIL", number, name, said))
    other = [e for e in errors if id(e) not in claimed and not e[1].startswith("aborting due to")]
    for code, text, _ in other:
        print("OTHER: %s %s" % (code, text))
    if built.returncode == 0:
        print("the examples compiled")
    print("%d examples, %d not refused for the item they name, %d other errors" % (len(examples), failed, len(other)))
    return 0 if examples and not failed and not other and built.returncode != 0 else 1


if __name__ == "__main__":
    sys.exit(main())
