#!/usr/bin/env python3
"""Check package-local test vectors against the canonical tracked vectors."""
from pathlib import Path
import sys

root = Path(__file__).resolve().parent.parent
count = 0
bad = []
for crate in ("dostoevsky-format", "dostoevsky-core", "dostoevsky-wire", "dostoevsky-cli"):
    for local in sorted((root / "rust" / "crates" / crate / "testdata").glob("*")):
        canonical = (root / "contracts" / "v1" / "wire" / "vectors.json" if local.name == "wire-vectors.json"
                     else root / "rust" / "testdata" / local.name)
        count += 1
        if not canonical.is_file() or canonical.read_bytes() != local.read_bytes():
            bad.append(str(local.relative_to(root)))
if not count or bad:
    print("package fixture mismatch:", ", ".join(bad) or "no fixtures", file=sys.stderr)
    sys.exit(1)
print("package fixtures match:", count)
