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

verifier = Path(__file__).with_name("verify_provider.py")
verify = [sys.executable, str(verifier), str(fixture), str(ledger), "order-1", str(payload)]
assert lookup()["count"] == 0
assert subprocess.run(verify, capture_output=True).returncode != 0, "missing provider evidence must fail"
first = invoke()
assert json.loads(subprocess.check_output(verify))["sequence"] == first["sequence"]
other_ledger = root / "other-provider"
other_ledger.mkdir()
other_base = [sys.executable, str(fixture), "--ledger-dir", str(other_ledger)]
subprocess.check_output(other_base + ["invoke", "--operation", "order-1", "--payload-file", str(payload)])
subprocess.check_output(other_base + ["invoke", "--operation", "unexpected", "--payload-file", str(payload)])
other_lookup = json.loads(subprocess.check_output(other_base + ["lookup", "--operation", "order-1"]))
assert (other_lookup["count"], other_lookup["total_count"]) == (1, 2)
assert subprocess.run([sys.executable, str(verifier), str(fixture), str(other_ledger), "order-1", str(payload)], capture_output=True).returncode != 0, "unrelated invocation must fail closed"
wrong = root / "wrong-payload"
wrong.write_bytes(b"different")
assert subprocess.run(verify[:-1] + [str(wrong)], capture_output=True).returncode != 0, "wrong payload must fail"
with concurrent.futures.ThreadPoolExecutor(max_workers=8) as executor:
    results = list(executor.map(lambda _: invoke(), range(8)))
assert sorted(row["sequence"] for row in results) == list(range(2, 10))
observed = lookup()
assert observed["count"] == 9
assert len({row["payload_sha256"] for row in observed["records"]}) == 1
# Reopening a fresh provider process sees the existing independent ledger.
assert subprocess.run(verify, capture_output=True).returncode != 0, "multiple calls must fail closed"
assert invoke()["sequence"] == 10
assert lookup()["count"] == 10
with (ledger / "invocations.jsonl").open("ab") as handle:
    handle.write(b"{incomplete")
    handle.flush()
result = subprocess.run(base + ["lookup", "--operation", "order-1"], capture_output=True)
assert result.returncode != 0, "a partial ledger must fail closed"
corrupt_bytes = (ledger / "invocations.jsonl").read_bytes()
result = subprocess.run(base + ["invoke", "--operation", "order-1", "--payload-file", str(payload)], capture_output=True)
assert result.returncode != 0, "a partial ledger must reject invocation"
assert (ledger / "invocations.jsonl").read_bytes() == corrupt_bytes, "rejected invocation must not append an effect"
print("fake-provider fixture: concurrent, reopen and corrupt-ledger checks passed")
