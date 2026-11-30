#!/usr/bin/env python3
"""Runs the two command-line tools of each engine on the same directories with the same arguments, and compares them.

  cli_compare.py --go-repair BIN --rust-repair BIN --go-storage BIN --rust-storage BIN --go-driver BIN

For every case each engine's tool gets its own copy of the same directory. What must be equal: the exit status, standard
output, standard error, and every file left behind. Three things are made equal before comparing, because they differ
from run to run in one engine too: the directory the case runs in, the name the tool was started by (which Go's usage
text repeats), and the numbers that end the names of the files and directories a tool creates (a time in
"journal.v1.damaged-N" and "journal.v1.pre-upgrade-N", a random number in ".NAME.backup-N").

The stores are written by the Go conformance driver with its clock fixed, and then damaged by this script.
Exit status: 0 every case is the same in both engines, 1 a case differs, 2 the comparison could not be made.
"""
import argparse
import importlib.util
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("differential", os.path.join(HERE, "differential.py"))
differential = importlib.util.module_from_spec(spec)
spec.loader.exec_module(differential)

TABLE = []
for n in range(256):
    c = n
    for _ in range(8):
        c = (c >> 1) ^ 0x82F63B78 if c & 1 else c >> 1
    TABLE.append(c)


def crc32c(data):
    c = 0xFFFFFFFF
    for b in data:
        c = TABLE[(c ^ b) & 0xFF] ^ (c >> 8)
    return c ^ 0xFFFFFFFF


def frame(payload, signature=b"DOST0002"):
    head = signature + struct.pack(">II", len(payload), crc32c(payload))
    return head + struct.pack(">I", crc32c(head)) + payload


CONFIG = {"Node": "a", "Nodes": ["a"], "Topics": {"events": 1}}


def drive(driver, root, requests):
    """Writes a store with the Go conformance driver, its clock fixed."""
    lines = [{"op": "fix_inputs", "start": 1800000000000000000, "step": 1000, "seed": 7}] + requests
    done = subprocess.run([driver], input="".join(json.dumps(r) + "\n" for r in lines).encode(), cwd=root, capture_output=True)
    replies = [json.loads(line) for line in done.stdout.splitlines()]
    if done.returncode != 0 or len(replies) != len(lines) or not all(r.get("ok") for r in replies):
        raise SystemExit("cli_compare.py: the driver could not write a store: %s %s" % (done.stdout[-300:], done.stderr[-300:]))


def fixtures(driver, root):
    """Every directory the cases use, under root. Returns nothing: the cases name them."""
    opened = {"op": "open", "node": "a", "nodes": ["a"], "topics": {"events": 1}}
    work = [
        {"op": "publish_batch", "items": [{"topic": "events", "value": "YQ==", "id": "a%d" % i} for i in range(5)]},
        {"op": "commit_batch", "topic": "events", "group": "g", "offset": 0, "next": 3, "state": "cw=="},
        {"op": "close"},
    ]
    drive(driver, root, [dict(opened, dir="legacy", segmented=False)] + work)
    drive(driver, root, [dict(opened, dir="segmented", segmented=True)] + work[:2] + [
        {"op": "retain", "floors": [{"topic": "events", "partition": 0, "floor": 1}]}, {"op": "close"}])
    journal = open(os.path.join(root, "legacy", "journal.v1"), "rb").read()

    def store(name, data):
        os.makedirs(os.path.join(root, name))
        with open(os.path.join(root, name, "journal.v1"), "wb") as f:
            f.write(data)

    store("torn", journal[:-7])
    middle = bytearray(journal)
    middle[len(journal) // 2] ^= 0x41
    store("damaged-middle", bytes(middle))
    last = bytearray(journal)
    last[-3] ^= 0x41
    store("damaged-last", bytes(last))
    store("zero-tail", journal + bytes(64))
    store("not-an-entry", journal + frame(b"not json"))
    store("not-an-entry-then-more", journal + frame(b"[1,2]") + frame(b'{"Fence":1}'))
    store("empty", b"")
    store("garbage", b"this is no journal at all, and it is longer than one header")
    old = b"".join(frame(json.dumps(p, separators=(",", ":")).encode(), b"DOST0001") for p in (
        {"Config": CONFIG},
        {"Record": {"Topic": "events", "Number": 0, "Key": "", "Value": "YQ==", "ID": "", "Offset": 0, "Time": "2026-11-30T10:00:00Z"}},
    ))
    store("old", old)
    store("old-torn", old[:-5])
    store("old-damaged", old[:30] + b"\x00" + old[31:])
    store("old-first-write", b"DOST0001\x00\x00")
    store("workflow", b"DOST-WORKFLOW-02\n" + bytes(40))
    os.makedirs(os.path.join(root, "no-journal"))
    os.makedirs(os.path.join(root, "journal-is-a-directory", "journal.v1"))
    os.makedirs(os.path.join(root, "taken"))
    for name, text in (("config.json", json.dumps(CONFIG)), ("config-other-node.json", json.dumps(dict(CONFIG, Node="b", Nodes=["b"]))),
                       ("config-resized.json", json.dumps(dict(CONFIG, Topics={"events": 2}))), ("config-not-json.json", "{not json"),
                       ("config-wrong-type.json", '{"Node": 5}'), ("config-null.json", "null"), ("config-empty.json", ""),
                       ("config-more.json", json.dumps(dict(CONFIG, Extra=1)))):
        with open(os.path.join(root, name), "w") as f:
            f.write(text)


STORES = ["legacy", "segmented", "torn", "damaged-middle", "damaged-last", "zero-tail", "not-an-entry", "not-an-entry-then-more",
          "empty", "garbage", "old", "old-torn", "old-damaged", "old-first-write", "workflow", "no-journal", "journal-is-a-directory",
          "nowhere"]

REPAIR = [[], ["-h"], ["-help"], ["--help"], ["-x"], ["-data"], ["-data", "legacy", "extra"], ["extra", "-data", "legacy"],
          ["-repair"], ["-data", ""], ["-data=legacy"], ["--data=legacy"], ["-data", "legacy", "--"], ["-data", "legacy", "--", "x"],
          ["-data", "legacy", "-discard-later-frames"], ["-data", "legacy", "-repair", "-upgrade"],
          ["-data", "legacy", "-repair=maybe"], ["-data", "legacy", "-repair=false", "-discard-later-frames"],
          ["-data", "legacy", "-repair=F"], ["-data", "damaged-middle", "-repair=1", "-discard-later-frames=T"],
          ["-data", "legacy", "---repair"], ["-data", "legacy", "-=x"], ["-data", "legacy", "-"], ["-data", "torn", "-data", "legacy"],
          ["-data", "./legacy/../legacy/"], ["-data", "legacy/journal.v1"]]
for name in STORES:
    REPAIR += [["-data", name], ["-data", name, "-repair"], ["-data", name, "-repair", "-discard-later-frames"], ["-data", name, "-upgrade"]]

C = ["-config", "config.json"]
STORAGE = [[], ["-h"], ["-help"], ["-x"], ["-mode"], ["-data", "legacy"], C, ["-data", "legacy"] + C + ["extra"],
           ["-data", "legacy"] + C + ["-mode", "other"], ["-data", "legacy"] + C + ["-mode", ""],
           ["-data", "legacy"] + C + ["-dest", "out"], ["-data", "legacy"] + C + ["-mode", "backup"],
           ["-data", "legacy"] + C + ["-mode", "migrate"], ["-data", "legacy"] + C + ["-mode", "prepare-ids", "-dest", "out"],
           ["-data", "legacy", "-config", "nowhere.json"], ["-data", "legacy", "-config", "legacy"],
           ["-data", "legacy", "-config", "config-not-json.json"], ["-data", "legacy", "-config", "config-wrong-type.json"],
           ["-data", "legacy", "-config", "config-null.json"], ["-data", "legacy", "-config", "config-empty.json"],
           ["-data", "legacy", "-config", "config-more.json"], ["-data", "legacy", "-config", "config-other-node.json"],
           ["-data", "legacy", "-config", "config-resized.json"], ["-data", "segmented", "-config", "config-other-node.json"],
           ["-data", "segmented", "-config", "config-resized.json"],
           ["--mode=verify", "--data=segmented", "--config=config.json"]]
for name in STORES:
    STORAGE += [["-data", name] + C, ["-data", name] + C + ["-mode", "prepare-ids"], ["-data", name] + C + ["-mode", "backup", "-dest", "out"],
                ["-data", name] + C + ["-mode", "migrate", "-dest", "out"]]
for name in ("legacy", "segmented"):
    for dest in ("taken", "legacy", "out/inner", "nowhere/inner", "../outside", "./a/../out/", ""):
        STORAGE += [["-data", name] + C + ["-mode", "backup", "-dest", dest], ["-data", name] + C + ["-mode", "migrate", "-dest", dest]]

NUMBERED = re.compile(rb"(journal\.v1\.(?:damaged|pre-upgrade)-|\.backup-)[0-9]+")


def alias(found):
    """The tree with the numbers gone from the names the tools number."""
    return {NUMBERED.sub(rb"\1N", name.encode()).decode(): item for name, item in found.items()}


def run(tool, args, template, top, label):
    """One tool on its own copy of the directories. Returns what is compared."""
    root = os.path.join(top, label)
    shutil.copytree(template, os.path.join(root, "work"), symlinks=True)
    link = os.path.join(root, "tool")
    os.symlink(os.path.abspath(tool), link)   # both engines' tools are started by the same name
    try:
        done = subprocess.run([link] + args, cwd=os.path.join(root, "work"), capture_output=True, stdin=subprocess.DEVNULL, timeout=120)
    except subprocess.TimeoutExpired:
        raise SystemExit("cli_compare.py: %s %s did not end" % (tool, " ".join(args)))

    def said(stream):
        return NUMBERED.sub(rb"\1N", stream.replace(root.encode(), b"<run>"))

    files = alias(differential.tree(os.path.join(root, "work")))
    shutil.rmtree(root)
    return {"status": done.returncode, "stdout": said(done.stdout), "stderr": said(done.stderr), "files": files}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("go-repair", "rust-repair", "go-storage", "rust-storage", "go-driver"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--show", action="store_true", help="print what each case answered, not only whether the engines agree")
    args = parser.parse_args()
    differing, statuses = 0, {}
    with tempfile.TemporaryDirectory() as top:
        template = os.path.join(top, "template")
        os.makedirs(template)
        fixtures(os.path.abspath(args.go_driver), template)
        for tool, go, rust, cases in (("dost-repair", args.go_repair, args.rust_repair, REPAIR), ("dost-storage", args.go_storage, args.rust_storage, STORAGE)):
            for case in cases:
                a, b = run(go, case, template, top, "go"), run(rust, case, template, top, "rust")
                same = a == b
                differing += not same
                statuses[(tool, a["status"])] = statuses.get((tool, a["status"]), 0) + 1
                print("%s  %s %s  (status %d)" % ("same  " if same else "DIFFER", tool, " ".join(repr(x) if x == "" else x for x in case), a["status"]))
                if args.show and same:
                    for stream in ("stdout", "stderr"):
                        for line in a[stream].decode(errors="replace").splitlines():
                            print("          %s: %s" % (stream, line))
                if not same:
                    for key in ("status", "stdout", "stderr"):
                        if a[key] != b[key]:
                            print("        go   %s: %r" % (key, a[key]))
                            print("        rust %s: %r" % (key, b[key]))
                    if a["files"] != b["files"]:
                        print("        files: %s" % differential.first_difference(a["files"], b["files"]))
    for (tool, status), count in sorted(statuses.items()):
        print("%s: %d cases ended with status %d in Go" % (tool, count, status))
    print("%d cases, %d different" % (len(REPAIR) + len(STORAGE), differing))
    return 1 if differing else 0


if __name__ == "__main__":
    sys.exit(main())
