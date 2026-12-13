#!/usr/bin/env python3
"""Check package-local test vectors against the canonical tracked vectors."""
from pathlib import Path
import sys

root = Path(__file__).resolve().parent.parent
count = 0
bad = []
# Expected package fixtures: a glob alone cannot detect a deleted file.
required = {
    'dostoevsky-format': (
        'base64-go.txt',
        'checkpoint3-go.txt',
        'crc32c-go.txt',
        'frame3-go.txt',
        'frametime-go.txt',
        'gojson-reader.txt',
        'gojson-strings.txt',
        'goquote-go.txt',
        'gotime-go.txt',
        'idtable-go.txt',
        'recordscan-go.txt',
        'segindex-go.txt',
        'sha256-lengths.txt',
    ),
    'dostoevsky-core': (
        'driver-codes-v1.txt',
        'foreign-text-go.txt',
        'index-misc-go.txt',
        'journal-entries-go.txt',
        'journal-go.txt',
        'json-errors-go.txt',
        'logstate-go.txt',
        'repair-go.txt',
        'retention-go.txt',
        'seam-go.txt',
        'seglayer-go.txt',
        'sketch-go.txt',
        'workflowlog-go.txt',
    ),
    'dostoevsky-wire': (
        'wire-go.txt',
        'wire-more-go.txt',
        'wire-vectors.json',
    ),
    'dostoevsky-cli': (
        'driver-requests-go.txt',
    ),
}
for crate, names in required.items():
    for name in names:
        local = root / "rust" / "crates" / crate / "testdata" / name
        if not local.is_file():
            bad.append(str(local.relative_to(root)))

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
