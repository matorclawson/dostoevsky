#!/usr/bin/env python3
"""Fail when user-facing documentation or a diagram in docs/img uses a retired name for a thing docs/glossary.md names.

Error strings are not read: "checkpoint or message ID conflict" is the same exact text in the Go and Rust engines.
"""
import pathlib
import re
import sys

RETIRED = {r"message[ -]IDs?": "producer ID"}


def main(root):
    files = [root / "README.md"] + sorted((root / "docs").glob("*.md")) + sorted((root / "clients").glob("*/README.md")) \
        + sorted((root / "docs" / "img").rglob("*.svg"))
    found = 0
    for path in files:
        if path.name == "glossary.md":
            continue
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            for pattern, name in RETIRED.items():
                for hit in re.finditer(r"\b%s\b" % pattern, line, re.IGNORECASE):
                    print("%s:%d: retired term %r, write %r" % (path.relative_to(root), number, hit.group(0), name))
                    found += 1
    print("retired terms: %d in %d files read" % (found, len(files)))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parents[1]))
