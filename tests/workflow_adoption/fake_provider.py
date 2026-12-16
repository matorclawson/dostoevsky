#!/usr/bin/env python3
"""Non-idempotent, independently durable provider fixture for crash acceptance.

The caller creates the ledger directory before use. Each invocation appends one
fsynced record, even when operation and payload repeat. This fixture never calls
workflow code and must be kept outside the workflow store directory.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import sys


def ledger_path(directory: str) -> Path:
    root = Path(directory)
    if not root.is_dir():
        raise ValueError("provider ledger directory must already exist")
    return root / "invocations.jsonl"


def records(handle):
    handle.seek(0)
    result = []
    for line in handle:
        if not line.endswith(b"\n"):
            raise ValueError("incomplete provider ledger record")
        row = json.loads(line)
        if set(row) != {"sequence", "operation", "payload_sha256"} or row["sequence"] != len(result) + 1:
            raise ValueError("invalid provider ledger record")
        result.append(row)
    return result


def run():
    parser = argparse.ArgumentParser()
    parser.add_argument("--ledger-dir", required=True)
    sub = parser.add_subparsers(dest="command", required=True)
    invoke = sub.add_parser("invoke")
    invoke.add_argument("--operation", required=True)
    invoke.add_argument("--payload-file", required=True)
    lookup = sub.add_parser("lookup")
    lookup.add_argument("--operation", required=True)
    args = parser.parse_args()
    if not args.operation:
        raise ValueError("operation must not be empty")
    path = ledger_path(args.ledger_dir)
    # Open a stable lock file first, so creation and directory sync are serialized.
    lock_fd = os.open(path.parent / ".lock", os.O_CREAT | os.O_RDWR, 0o600)
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX)
        existed = path.exists()
        with path.open("a+b") as handle:
            rows = records(handle)
            if not existed:
                os.fsync(handle.fileno())
                dir_fd = os.open(path.parent, os.O_RDONLY)
                try:
                    os.fsync(dir_fd)
                finally:
                    os.close(dir_fd)
            if args.command == "invoke":
                digest = hashlib.sha256(Path(args.payload_file).read_bytes()).hexdigest()
                row = {"sequence": len(rows) + 1, "operation": args.operation, "payload_sha256": digest}
                handle.seek(0, os.SEEK_END)
                handle.write((json.dumps(row, sort_keys=True, separators=(",", ":")) + "\n").encode())
                handle.flush()
                os.fsync(handle.fileno())
                print(json.dumps(row, sort_keys=True))
            else:
                matches = [row for row in rows if row["operation"] == args.operation]
                print(json.dumps({"operation": args.operation, "count": len(matches), "total_count": len(rows), "records": matches}, sort_keys=True))
    finally:
        os.close(lock_fd)


if __name__ == "__main__":
    try:
        run()
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"fake provider: {exc}", file=sys.stderr)
        sys.exit(1)
