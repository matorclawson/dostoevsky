#!/usr/bin/env python3
"""Check package-local test vectors against the canonical tracked vectors."""
from pathlib import Path
import sys

root = Path(__file__).resolve().parent.parent
count = 0
bad = []
# This fixture is required by errors.rs and must ship inside the crate archive.
# A glob of existing files alone cannot detect that it was accidentally removed.
required = root / "rust" / "crates" / "dostoevsky-core" / "testdata" / "driver-codes-v1.txt"
if not required.is_file():
    bad.append(str(required.relative_to(root)))
for crate in ("dostoevsky-format", "dostoevsky-core", "dostoevsky-wire", "dostoevsky-cli"):
    for local in sorted((root / "rust" / "crates" / crate / "testdata").glob("*")):
        canonical = (root / "contracts" / "v1" / "wire" / "vectors.json" if local.name == "wire-vectors.json"
                     else root / "rust" / "testdata" / local.name)
        count += 1
        if not canonical.is_file() or canonical.read_bytes() != local.read_bytes():
            bad.append(str(local.relative_to(root)))
for crate, filenames in {
    "dostoevsky-cli": ("core_testing.rs", "temp_dir.rs"),
    "dostoevsky-server": ("core_testing.rs",),
    "dostoevsky-memory": ("temp_dir.rs",),
}.items():
    for name in filenames:
        local = root / "rust" / "crates" / crate / "test-support" / name
        canonical = (root / "rust" / "crates" / "dostoevsky-core" / "src" / "testing.rs"
                     if name == "core_testing.rs" else root / "rust" / "tests" / "support" / "temp_dir.rs")
        count += 1
        if not local.is_file() or local.read_bytes() != canonical.read_bytes():
            bad.append(str(local.relative_to(root)))
if not count or bad:
    print("package fixture mismatch:", ", ".join(bad) or "no fixtures", file=sys.stderr)
    sys.exit(1)
print("package fixtures match:", count)
