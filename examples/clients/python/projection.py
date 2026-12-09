"""Keep a table from a stream: publish repository observations, then rebuild the table by reading from offset 0.

Needs a running gateway and DOSTOEVSKY_TOKEN, as worker.py does. The observations are made up.
"""
import json
import os

from dostoevsky_client import Client

TOPIC = "repo-observations"


def publish(client, scan_id, seq, event):
    event = dict(event, v=1, host="host-a", repo="owner/repo-a", scan_id=scan_id, seq=seq)
    # One encoding for each event: a retry sends the same bytes under the same id and is stored once.
    value = json.dumps(event, sort_keys=True, separators=(",", ":")).encode()
    return client.publish(TOPIC, value, key="host-a/owner/repo-a", id=f"host-a/{scan_id}/{seq}")


def scan(client, scan_id, refs, *, full):
    """One pass: its rows first, then the scan event that says whether the pass listed everything."""
    for seq, row in enumerate(refs):
        publish(client, scan_id, seq, dict(row, kind="ref"))
    publish(client, scan_id, len(refs), {"kind": "scan", "full": full, "complete": True})


def project(client):
    """The table, from the stream alone. Nothing else is stored, so it can be rebuilt at any time."""
    rows, offset = {}, 0
    while (record := client.read(TOPIC, 0, offset)) is not None:
        event, offset = json.loads(record.value), offset + 1
        where = (event["host"], event["repo"])
        if event["kind"] == "scan":
            if event["full"] and event["complete"]:  # only then does a missing row mean it is gone
                rows = {k: v for k, v in rows.items() if k[:2] != where or v["scan_id"] == event["scan_id"]}
        elif event["deleted"]:
            rows.pop((*where, event["ref"]), None)
        else:
            rows[(*where, event["ref"])] = event
    return {key[2]: row["unpushed"] for key, row in rows.items()}


def ref(name, unpushed, deleted=False):
    return {"ref": name, "unpushed": unpushed, "deleted": deleted}


def main():
    client = Client(os.getenv("DOSTOEVSKY_URL", "http://127.0.0.1:8787"), os.environ["DOSTOEVSKY_TOKEN"])
    scan(client, "scan-1", [ref("main", 0), ref("topic-a", 2), ref("topic-b", 1)], full=True)
    scan(client, "scan-2", [ref("topic-a", 3), ref("topic-b", 1, deleted=True)], full=False)
    print("after a pass of changes:", project(client))
    scan(client, "scan-3", [ref("main", 0)], full=True)
    print("after a full pass:", project(client))


if __name__ == "__main__":
    main()
