#!/usr/bin/env python3
"""Emit a put-many TSV for the pinned, synthetic acceptance inputs."""
import hashlib
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parent
rows = [("sow-v1.md", "project/fixture/PLAN-1", 1),
        ("sow-v2.md", "project/fixture/PLAN-1", 2),
        ("mail-v1.md", "mail/fixture/MSG-1", 1)]
for name, key, order in rows:
    path = root / "inputs" / name
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    # ID has five components, with the final component matching the digest.
    fields = [f"{key}/rev/{digest}", digest, str(path), str(order), f"fixture/{name}"]
    if any("\t" in value or "\n" in value for value in fields):
        sys.exit("fixture path cannot contain a tab or newline")
    print("\t".join(fields))
