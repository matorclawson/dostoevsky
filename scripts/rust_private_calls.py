#!/usr/bin/env python3
"""Checks why each `compile_fail` example in the core crate's documentation fails to compile.

rustdoc accepts such an example when it fails for any reason, a misspelt name included. This builds the same examples
as one test file and requires that each is refused for calling something private (E0603 for a function, E0624 for a
method) and that nothing else is wrong. It prints one line per example and exits 0 only then.

Run it from the repository root. It writes one file into the crate's tests directory and removes it again.
"""
import os
import re
import subprocess
import sys

CRATE = os.path.join("rust", "crates", "dostoevsky-core")
PROBE = os.path.join(CRATE, "tests", "zz_private_calls.rs")


def main():
    source = open(os.path.join(CRATE, "src", "lib.rs")).read()
    blocks = re.findall(r"//! ```compile_fail\n(.*?)//! ```\n", source, re.S)
    out = ["#![allow(unused)]"]
    for i, block in enumerate(blocks):
        body = "\n".join(line[4:] if line.startswith("//! ") else line[3:] for line in block.rstrip("\n").split("\n"))
        if body.lstrip().startswith("fn "):
            body = re.sub(r"fn (\w+)\(", lambda m: "fn %s_%d(" % (m.group(1), i), body, count=1)
        else:
            body = "fn top_%d() {\n%s\n}" % (i, body)
        out.append(body)
    with open(PROBE, "w") as f:
        f.write("\n".join(out) + "\n")
    try:
        # From inside rust/, where the workspace's own settings say where build output goes.
        built = subprocess.run(["cargo", "build", "--locked", "-p", "dostoevsky-core", "--test", "zz_private_calls"],
                               cwd="rust", capture_output=True, text=True)
    finally:
        os.remove(PROBE)
    errors = re.findall(r"^error(?:\[(E\d+)\])?: (.*)$", built.stderr, re.M)
    private = sorted(text for code, text in errors if code in ("E0603", "E0624"))
    other = [text for code, text in errors if code not in ("E0603", "E0624") and not text.startswith("could not compile")]
    for text in private:
        print("refused:", text)
    for text in other:
        print("OTHER:", text)
    ok = len(private) == len(blocks) and not other and built.returncode != 0
    print("%d examples, %d refused for calling something private, %d other errors" % (len(blocks), len(private), len(other)))
    return 0 if ok and blocks else 1


if __name__ == "__main__":
    sys.exit(main())
