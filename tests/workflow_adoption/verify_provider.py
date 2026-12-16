#!/usr/bin/env python3
"""Verify conclusive evidence from the isolated fake provider, never a real provider."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

fixture, ledger, operation, payload = sys.argv[1:]
result = subprocess.run([sys.executable, fixture, "--ledger-dir", ledger, "lookup", "--operation", operation],
                        check=True, capture_output=True, text=True, timeout=30)
record = json.loads(result.stdout)
digest = hashlib.sha256(Path(payload).read_bytes()).hexdigest()
if record["count"] != 1 or record["total_count"] != 1 or len(record["records"]) != 1:
    raise SystemExit("provider evidence is inconclusive")
evidence = record["records"][0]
if evidence["operation"] != operation or evidence["payload_sha256"] != digest:
    raise SystemExit("provider evidence does not match the operation and payload")
print(json.dumps(evidence, sort_keys=True, separators=(",", ":")))
