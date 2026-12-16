#!/usr/bin/env python3
"""Run with an existing, empty scratch directory on the gate host."""
import concurrent.futures
import json
from pathlib import Path
import subprocess
import sys

fixture = Path(__file__).with_name("fake_provider.py")
root = Path(sys.argv[1])
if not root.is_dir() or any(root.iterdir()):
    raise SystemExit("scratch must be an existing empty directory")
ledger = root / "provider"
ledger.mkdir()
payload = root / "payload"
payload.write_bytes(b"fixture payload\n")
base = [sys.executable, str(fixture), "--ledger-dir", str(ledger)]

def invoke():
    return json.loads(subprocess.check_output(base + ["invoke", "--operation", "order-1", "--payload-file", str(payload)]))

def lookup():
    return json.loads(subprocess.check_output(base + ["lookup", "--operation", "order-1"]))

assert lookup()["count"] == 0
with concurrent.futures.ThreadPoolExecutor(max_workers=8) as executor:
    results = list(executor.map(lambda _: invoke(), range(8)))
assert sorted(row["sequence"] for row in results) == list(range(1, 9))
observed = lookup()
assert observed["count"] == 8
assert len({row["payload_sha256"] for row in observed["records"]}) == 1
# Reopening a fresh provider process sees the existing independent ledger.
assert invoke()["sequence"] == 9
assert lookup()["count"] == 9
with (ledger / "invocations.jsonl").open("ab") as handle:
    handle.write(b"{incomplete")
    handle.flush()
result = subprocess.run(base + ["lookup", "--operation", "order-1"], capture_output=True)
assert result.returncode != 0, "a partial ledger must fail closed"
print("fake-provider fixture: concurrent, reopen and corrupt-ledger checks passed")
