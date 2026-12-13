#!/usr/bin/env python3
"""Emit ordered JSONL for mem reconcile using only pinned synthetic inputs."""
import hashlib
import json
from pathlib import Path

root = Path(__file__).resolve().parent
rows = [
    ("sow-v1.md", "project/fixture/PLAN-1", 1),
    ("sow-v2.md", "project/fixture/PLAN-1", 2),
    ("mail-v1.md", "mail/fixture/MSG-1", 1),
    ("rule.md", "project/fixture/RULE-1", 1),
    ("frontier-old.md", "project/fixture/FRONTIER-OLD", 1),
    ("frontier-new.md", "project/fixture/FRONTIER-NEW", 1),
    ("intent.md", "project/fixture/INTENT-1", 1),
]
for name, key, order in rows:
    path = root / "inputs" / name
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    print(json.dumps({"id": f"{key}/rev/{digest}", "order": order,
                      "sha256": digest, "repo_path": f"fixture/{name}",
                      "file": str(path)}, sort_keys=True))
