#!/usr/bin/env python3
"""Test-only conformance driver through the C ABI; supports single-node legacy traces."""
import base64
import ctypes as c
import json
import os
import sys

lib = c.CDLL(os.environ["DOST_CAPI_LIBRARY"])

class Bytes(c.Structure):
    _fields_ = [("data", c.POINTER(c.c_ubyte)), ("len", c.c_size_t)]
class Topic(c.Structure):
    _fields_ = [("name", Bytes), ("partitions", c.c_int64)]
class Owned(c.Structure):
    _fields_ = [("data", c.POINTER(c.c_ubyte)), ("len", c.c_size_t)]
class Record(c.Structure):
    _fields_ = [("topic", Owned), ("partition", c.c_int64), ("offset", c.c_int64), ("key", Owned),
                ("value", Owned), ("value_present", c.c_uint8), ("id", Owned), ("time_ns", c.c_int64)]
class Floor(c.Structure):
    _fields_ = [("topic", Bytes), ("partition", c.c_int64), ("offset", c.c_int64)]
class Position(c.Structure):
    _fields_ = [("next", c.c_int64), ("state", Owned), ("state_present", c.c_uint8)]
class Page(c.Structure):
    _fields_ = [("records", c.POINTER(Record)), ("len", c.c_size_t), ("next", c.c_int64)]

I, U, B = c.c_int64, c.c_uint64, Bytes
signatures = {
    "dost_test_fix": ([I, I, U], c.c_int32),
    "dost_node_open": ([B, B, c.POINTER(Topic), c.c_size_t, c.POINTER(U)], c.c_int32),
    "dost_node_close": ([U], c.c_int32),
    "dost_node_publish": ([U, U, B, B, B, c.c_uint8, B, c.POINTER(Record)], c.c_int32),
    "dost_node_read": ([U, U, B, I, I, c.c_uint8, c.POINTER(Record)], c.c_int32),
    "dost_node_read_batch": ([U, U, B, I, I, I, I, c.c_uint8, c.POINTER(Page)], c.c_int32),
    "dost_node_retain": ([U, U, c.POINTER(Floor), c.c_size_t], c.c_int32),
    "dost_node_position": ([U, U, B, I, B, c.POINTER(Position)], c.c_int32),
    "dost_node_commit_batch": ([U, U, B, I, B, I, I, B, c.c_uint8], c.c_int32),
    "dost_record_free": ([c.POINTER(Record)], c.c_int32),
    "dost_page_free": ([c.POINTER(Page)], c.c_int32),
    "dost_position_free": ([c.POINTER(Position)], c.c_int32),
    "dost_error_copy": ([c.POINTER(Owned)], c.c_int32),
    "dost_owned_free": ([c.POINTER(Owned)], c.c_int32),
}
for name, (args, result) in signatures.items():
    function = getattr(lib, name)
    function.argtypes, function.restype = args, result

CODES = {1:"invalid", 2:"other", 3:"other", 4:"closed", 5:"journal_full", 6:"limit", 7:"owner",
         8:"conflict", 9:"expired", 10:"empty", 11:"corrupt_log", 12:"incomplete_backup",
         13:"backup_not_durable", 14:"upgrade_required", 15:"segmented_journal", 16:"later_frames",
         17:"not_repairable", 18:"exists", 19:"start_conflict", 20:"stale", 21:"missing", 22:"other"}

class Refused(Exception):
    def __init__(self, code, message):
        self.code, self.message = code, message

def checked(status):
    if status == 0:
        return
    detail = Owned()
    if lib.dost_error_copy(c.byref(detail)) != 0:
        raise RuntimeError("cannot copy C error")
    message = c.string_at(detail.data, detail.len).decode("utf-8") if detail.len else ""
    if lib.dost_owned_free(c.byref(detail)) != 0:
        raise RuntimeError("cannot free C error")
    raise Refused(CODES.get(status, "other"), message)

def encoded(value):
    if isinstance(value, bytes):
        return base64.b64encode(value).decode("ascii")
    raise TypeError(type(value))

def output(value):
    text = json.dumps(value, ensure_ascii=False, separators=(",", ":"), default=encoded)
    for char in "<>&\u2028\u2029":
        text = text.replace(char, "\\u%04x" % ord(char))
    return text

def copied(buffer):
    return c.string_at(buffer.data, buffer.len) if buffer.len else b""

def decoded_owned(record):
    return {"topic":copied(record.topic).decode(), "partition":record.partition, "offset":record.offset,
            "key":copied(record.key).decode(), "value":copied(record.value) if record.value_present else None,
            "id":copied(record.id).decode(), "time":str(record.time_ns)}

class Driver:
    def __init__(self):
        self.node = 0
        self.keep = []

    def data(self, value):
        raw = value.encode() if isinstance(value, str) else value
        if not raw:
            return Bytes(None, 0)
        buffer = (c.c_ubyte * len(raw)).from_buffer_copy(raw)
        self.keep.append(buffer)
        return Bytes(c.cast(buffer, c.POINTER(c.c_ubyte)), len(raw))

    def run(self, request):
        self.keep = []
        op = request.get("op") or ""
        if op == "fix_inputs":
            checked(lib.dost_test_fix(request.get("start") or 0, request.get("step") or 0, request.get("seed") or 0))
            return None
        if op == "open":
            if self.node or request.get("segmented"):
                raise Refused("other", "unsupported open")
            name = request.get("node") or ""
            if request.get("nodes") != [name]:
                raise Refused("other", "test driver supports one node")
            topics = request.get("topics") or {}
            values = (Topic * len(topics))(*(Topic(self.data(k), v) for k, v in sorted(topics.items())))
            self.keep.append(values)
            out = U()
            checked(lib.dost_node_open(self.data(os.fsencode(request.get("dir") or "")), self.data(name), values, len(values), c.byref(out)))
            self.node = out.value
            return {"truncated_at":0, "truncated_bytes":0}
        if not self.node:
            raise Refused("other", "dost-conform: no node is open")
        if op == "close":
            checked(lib.dost_node_close(self.node)); self.node = 0
            return None
        if op == "retain":
            floors = request.get("floors") or []
            values = (Floor * len(floors))(*(Floor(self.data(f["topic"]), f["partition"], f["floor"]) for f in floors))
            self.keep.append(values)
            checked(lib.dost_node_retain(self.node, 0, values, len(values)))
            return None
        topic, part = self.data(request.get("topic") or ""), request.get("partition") or 0
        offset = request.get("offset") or 0
        if op == "publish":
            raw = request.get("value")
            value = None if raw is None else base64.b64decode(raw, validate=True)
            out = Record()
            checked(lib.dost_node_publish(self.node, 0, topic, self.data(request.get("key") or ""), self.data(value or b""),
                                          value is not None, self.data(request.get("id") or ""), c.byref(out)))
            try: return decoded_owned(out)
            finally: checked(lib.dost_record_free(c.byref(out)))
        if op == "read":
            out = Record()
            checked(lib.dost_node_read(self.node, 0, topic, part, offset, 0, c.byref(out)))
            try: return decoded_owned(out)
            finally: checked(lib.dost_record_free(c.byref(out)))
        if op == "read_batch":
            out = Page()
            checked(lib.dost_node_read_batch(self.node, 0, topic, part, offset, request.get("records") or 0,
                                              request.get("bytes") or 0, 0, c.byref(out)))
            try: return {"next":out.next, "records":[decoded_owned(out.records[i]) for i in range(out.len)]}
            finally: checked(lib.dost_page_free(c.byref(out)))
        group = self.data(request.get("group") or "")
        if op == "position":
            out = Position()
            checked(lib.dost_node_position(self.node, 0, topic, part, group, c.byref(out)))
            try: return {"next":out.next, "state":copied(out.state) if out.state_present else None}
            finally: checked(lib.dost_position_free(c.byref(out)))
        if op == "commit_batch":
            raw = request.get("state")
            state = None if raw is None else base64.b64decode(raw, validate=True)
            checked(lib.dost_node_commit_batch(self.node, 0, topic, part, group, offset, request.get("next") or 0,
                                                self.data(state or b""), state is not None))
            return None
        raise Refused("other", "unsupported op " + op)

    def close(self):
        if self.node:
            checked(lib.dost_node_close(self.node)); self.node = 0


def main():
    driver = Driver()
    try:
        for line in sys.stdin:
            if not line.strip(): continue
            request = json.loads(line) or {}
            try:
                result = driver.run(request)
                reply = {"ok":True}
                if result is not None: reply["result"] = result
            except Refused as error:
                reply = {"ok":False, "error":error.code}
                if error.message: reply["message"] = error.message
            print(output(reply), flush=True)
    finally:
        driver.close()

if __name__ == "__main__":
    main()
