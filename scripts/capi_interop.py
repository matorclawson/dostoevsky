#!/usr/bin/env python3
"""Check a Go-written store through C and reopen the C changes through Go."""
import base64
import json
import os
import subprocess
import sys
import tempfile


def run_go(driver, requests):
    data = "".join(json.dumps(request) + "\n" for request in requests)
    result = subprocess.run([driver], input=data, text=True, capture_output=True, check=True)
    replies = [json.loads(line) for line in result.stdout.splitlines()]
    if len(replies) != len(requests) or any(not reply.get("ok") for reply in replies):
        raise RuntimeError("Go driver refused a request: %s\n%s" % (replies, result.stderr))
    return replies


def encoded(data):
    return base64.b64encode(data).decode("ascii")


def main():
    if len(sys.argv) != 3:
        raise SystemExit("usage: capi_interop.py GO_DRIVER C_DRIVER")
    go, c = (os.path.abspath(value) for value in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="dost-capi-interop-") as directory:
        store = os.path.join(directory, "store")
        opened = {"op": "open", "dir": store, "node": "a", "nodes": ["a"], "topics": {"events": 1}}
        run_go(go, [opened, {"op": "publish", "topic": "events", "value": encoded(b"\0g\0")}, {"op": "close"}])
        subprocess.run([c, store], check=True)
        replies = run_go(go, [opened, {"op": "read", "topic": "events", "partition": 0, "offset": 1},
                              {"op": "position", "topic": "events", "partition": 0, "group": "workers"},
                              {"op": "close"}])
        record, position = replies[1]["result"], replies[2]["result"]
        if record["value"] != encoded(b"\0c\0") or record["id"] != "c-id":
            raise RuntimeError("Go did not read the C publication: %r" % record)
        if position["next"] != 1 or position["state"] != encoded(b"\0s\0"):
            raise RuntimeError("Go did not read the C checkpoint: %r" % position)
    print("Go -> C -> Go store and checkpoint: matched")


if __name__ == "__main__":
    main()
