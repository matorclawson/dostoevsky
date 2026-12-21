"""Writes the computed release version into the files that carry it.

    python3 stamp.py X.Y.Z [ROOT]

The version of a release is computed by plan.py, so the tree holds only a
baseline. Every build and every publish job stamps the same version before it
builds. This sets, and nothing else:

  VERSION
  rust/Cargo.toml        [workspace.package] version, and the "=X.Y.Z" pin of each
                         workspace crate in [workspace.dependencies]
  rust/Cargo.lock        the version of each workspace crate
  rust/crates/dostoevsky-node/package.json, rust/crates/dostoevsky-wasm/package.json

The client packages under clients/ are versioned on their own and are not touched.
It refuses a version that is not plain X.Y.Z, and stops if a file does not hold
the number of places it should. Only the standard library is used.
"""

import re
import sys
from pathlib import Path

SEMVER = re.compile(r"\d+\.\d+\.\d+")


def fail(message):
    sys.exit(f"stamp.py: {message}")


def sub(path, pattern, replacement, expected, flags=0):
    text = path.read_text(encoding="utf-8")
    new, count = re.subn(pattern, replacement, text, flags=flags)
    if count != expected:
        fail(f"{path}: expected {expected} place(s) for {pattern!r}, found {count}")
    path.write_text(new, encoding="utf-8")


def main():
    if len(sys.argv) not in (2, 3) or not SEMVER.fullmatch(sys.argv[1]):
        fail("usage: stamp.py X.Y.Z [ROOT]")
    version = sys.argv[1]
    root = Path(sys.argv[2] if len(sys.argv) == 3 else ".")

    (root / "VERSION").write_text(version + "\n", encoding="utf-8")

    manifest = root / "rust" / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    package = re.search(
        r"(?m)^\[workspace\.package\]\n(?:.*\n)*?version = \"\d+\.\d+\.\d+\"", text
    )
    if package is None:
        fail(f"{manifest}: no version in [workspace.package]")
    pins = re.findall(
        r'(?m)^(dostoevsky[a-z-]* = \{ path = "crates/[a-z-]+", version = ")=\d+\.\d+\.\d+(" \})$',
        text,
    )
    if len(pins) < 1:
        fail(f"{manifest}: no workspace crate pins found")
    text = re.sub(
        r"(?m)^(\[workspace\.package\]\n(?:.*\n)*?version = \")\d+\.\d+\.\d+(\")",
        rf"\g<1>{version}\g<2>",
        text,
        count=1,
    )
    text = re.sub(
        r'(?m)^(dostoevsky[a-z-]* = \{ path = "crates/[a-z-]+", version = ")=\d+\.\d+\.\d+(" \})$',
        rf"\g<1>={version}\g<2>",
        text,
    )
    manifest.write_text(text, encoding="utf-8")

    members = sorted(
        path.parent.name for path in (root / "rust" / "crates").glob("*/Cargo.toml")
    )
    lock = root / "rust" / "Cargo.lock"
    sub(
        lock,
        r'(?m)^(name = "(?:'
        + "|".join(map(re.escape, members))
        + r')"\nversion = ")\d+\.\d+\.\d+(")',
        rf"\g<1>{version}\g<2>",
        len(members),
    )

    for crate in ("dostoevsky-node", "dostoevsky-wasm"):
        sub(
            root / "rust" / "crates" / crate / "package.json",
            r'(?m)^(  "version": ")\d+\.\d+\.\d+(",)$',
            rf"\g<1>{version}\g<2>",
            1,
        )
    print(f"stamped {version}")


if __name__ == "__main__":
    main()
