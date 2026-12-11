#!/usr/bin/env python3
"""A conformance driver over the Python binding: the lines of cmd/dost-conform, answered through `import dostoevsky_engine`.

It exists so that scripts/differential.py can compare the binding with the Go engine, reply for reply and file for
file. It answers the requests the binding has a call for, in the order of checks of the Go driver, and writes its
replies as Go's encoding/json writes them, so that the lines can be compared as bytes. Any other request is answered
with the code `other`. `fix_inputs` needs a module built with the `seam` feature.

A request this driver cannot bind, and an exception that is not the engine's (a TypeError from the binding, say),
end it with status 1 and no reply, which the runner reports as a broken comparison and not as a difference.
"""
import base64
import json
import sys

import dostoevsky_engine

NOT_OPEN = "dost-conform: no node is open"
NOT_BOUND = ("retain", "backup", "migrate", "arm", "disarm", "advance", "inspect", "repair", "upgrade")


def quote(text):
    """A string as Go's encoder writes it, with its HTML escaping on."""
    out = ['"']
    for c in text:
        n = ord(c)
        if c == '"' or c == "\\":
            out.append("\\" + c)
        elif c in "\b\f\n\r\t":
            out.append({"\b": "\\b", "\f": "\\f", "\n": "\\n", "\r": "\\r", "\t": "\\t"}[c])
        elif n < 0x20 or c in "<>&" or n in (0x2028, 0x2029):
            out.append("\\u%04x" % n)
        else:
            out.append(c)
    out.append('"')
    return "".join(out)


def encode(value):
    """A value as Go's encoder writes it. A dict is a struct: its members are written in the order they were put."""
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return quote(value)
    if isinstance(value, bytes):
        return '"' + base64.b64encode(value).decode() + '"'
    if isinstance(value, list):
        return "[" + ",".join(encode(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{" + ",".join(quote(k) + ":" + encode(v) for k, v in value.items()) + "}"
    raise TypeError("no encoding for %r" % (value,))


def a_map(**members):
    """A Go map: its keys are written in order."""
    return dict(sorted(members.items()))


def record(r):
    return {"topic": r.topic, "partition": r.partition, "offset": r.offset, "key": r.key, "value": r.value, "id": r.id,
            "time": str(r.time_ns)}


def reply(result, error):
    members = {"ok": error is None}
    if error is not None:
        members["error"] = error.code
        if str(error):
            members["message"] = str(error)
    if result is not None:
        members["result"] = result
    return (encode(members) + "\n").encode()


class Refused(Exception):
    """A refusal of the driver's own. The Go driver's are plain errors, which it reports as `other`."""
    code = "other"


def some_bytes(q, name):
    """A byte field: absent or null is Go's nil."""
    return None if q.get(name) is None else base64.b64decode(q[name], validate=True)


class Driver:
    def __init__(self):
        self.node = None

    def run(self, q):
        """One request: its result, which may be None. Raises what the engine or the driver refuses it with."""
        op = q.get("op") or ""
        if op == "fix_inputs":
            if self.node is not None:
                raise Refused("dost-conform: fix_inputs comes before anything is opened")
            seam = getattr(dostoevsky_engine, "_seam", None)
            if seam is None:
                raise Refused("dost-conform: this module was built without the seam")
            seam.fix(q.get("start") or 0, q.get("step") or 0, q.get("seed") or 0)
            return None
        if op == "open":
            if self.node is not None:
                raise Refused("dost-conform: a node or store is already open")
            n = dostoevsky_engine.open(q.get("dir") or "", node=q.get("node") or "", nodes=q.get("nodes"), topics=q.get("topics"),
                                segmented=bool(q.get("segmented")))
            self.node = n
            at, size = n.truncated
            return a_map(truncated_at=at, truncated_bytes=size)
        if op in NOT_BOUND or op.startswith("wf_"):
            raise Refused("dost-conform: the Python binding has no call for " + op)
        n = self.node
        if n is None:
            raise Refused(NOT_OPEN)
        topic, partition = q.get("topic") or "", q.get("partition") or 0
        offset, group = q.get("offset") or 0, q.get("group") or ""
        if op == "close":
            self.node = None
            n.close()
            return None
        if op == "publish":
            return record(n.publish(topic, some_bytes(q, "value"), key=q.get("key") or "", id=q.get("id") or ""))
        if op == "publish_batch":
            items = [(m.get("topic") or "", some_bytes(m, "value"), m.get("key") or "", m.get("id") or "")
                     for m in q.get("items") or []]
            return a_map(records=[record(r) for r in n.publish_batch(items)])
        if op == "read":
            return record(n.read(topic, partition, offset))
        if op == "read_batch":
            records, following = n.read_batch(topic, partition, offset, records=q.get("records") or 0, bytes=q.get("bytes") or 0)
            return a_map(records=[record(r) for r in records], next=following)
        if op == "position":
            following, state = n.position(topic, partition, group)
            return a_map(next=following, state=state)
        if op == "commit_batch":
            n.commit_batch(topic, partition, group, offset, q.get("next") or 0, some_bytes(q, "state"))
            return None
        if op == "verify":
            n.verify()
            return None
        raise Refused("dost-conform: unknown op " + op)


def serve(lines, out):
    driver = Driver()
    for line in lines:
        if not line.strip():
            continue
        q = json.loads(line)
        if q is None:
            q = {}
        if not isinstance(q, dict):
            raise ValueError("a request wants an object")
        result, error = None, None
        try:
            result = driver.run(q)
        except (dostoevsky_engine.Error, Refused) as e:
            error = e
            if q.get("op") == "publish_batch" and driver.node is not None and isinstance(e, dostoevsky_engine.Error):
                # The Go driver answers a refused batch with its list of records, which is then empty.
                result = a_map(records=[])
        out.write(reply(result, error))
        out.flush()
    if driver.node is not None:
        driver.node.close()


if __name__ == "__main__":
    try:
        serve(sys.stdin.buffer, sys.stdout.buffer)
    except Exception as e:  # the Go driver ends with status 1 and one line for any error of its own
        sys.stderr.write("%s: %s\n" % (type(e).__name__, e))
        sys.exit(1)
