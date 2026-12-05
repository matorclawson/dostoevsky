#!/usr/bin/env python3
"""Sends the byte strings of vectors.json to one or more servers and checks what each does with them, from outside.
Standard library only.

    python3 contracts/v1/wire/run.py --server go=PATH/TO/dostoevsky-server [--server other="PATH serve"]

Every vector a client sends is covered: a valid one is answered with its reply type (the "hello" vector with the bytes of
the "welcome" vector), an invalid one is treated as its scope says. The vectors a server sends are the business of the
codecs and clients that decode them; this runner uses only "welcome" and "welcome-unauthorized" of those.
"""
import argparse
import json
import os
import shlex
import shutil
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "server"))
sys.dont_write_bytecode = True
import run as server  # noqa: E402  the server area's runner: one connection and one server process

REPLY_TO = {"PUBLISH": ("publish_ok",), "READ": ("read_ok",), "POSITION": ("position_ok",),
            # The commit vector expects position 42, which an empty store does not have.
            "COMMIT": ("commit_ok", "error"), "PING": ("ping_ok",)}


def check(vector, valid, vectors, running, hello):
    sent = bytes.fromhex(vector["hex"])
    c = server.Connection(running)
    try:
        if vector["name"].startswith("hello"):
            c.write(sent)
            if valid:
                want = bytes.fromhex(vectors["welcome"]["hex"])
                got = c.exactly(len(want))
                if got != want:
                    raise server.Failed("welcome %s, expected %s" % (got.hex(), want.hex()))
            elif vector["scope"] == "close-without-reply":
                c.closed(server.TIMEOUT)
            elif vector["scope"] == "welcome":
                got = c.exactly(17)
                if got[:4] != b"DSTV" or got[4] != vector["code"] or any(got[5:]):
                    raise server.Failed("welcome %s, expected status %d" % (got.hex(), vector["code"]))
                c.closed(server.TIMEOUT)
            else:
                raise server.Failed("unknown scope %r" % vector["scope"])
            return
        c.write(hello)
        if c.exactly(17)[4]:
            raise server.Failed("the example token was refused")
        c.write(sent)
        r = c.reply()
        if valid:
            fields = vector["fields"]
            if r["type"] not in REPLY_TO[fields["type"]] or r["id"] != fields["request_id"]:
                raise server.Failed("reply %s" % server.shown(r))
            if r["type"] == "error" and r["code"] != "conflict":
                raise server.Failed("reply %s" % server.shown(r))
            return
        rid = int.from_bytes(sent[6:10], "little") if vector["scope"] == "request" else 0
        if vector["scope"] not in ("request", "connection"):
            raise server.Failed("unknown scope %r" % vector["scope"])
        if r["type"] != "error" or r["id"] != rid or r["code"] != server.CODES[vector["code"]]:
            raise server.Failed("reply %s, expected %s under id %d" % (server.shown(r), server.CODES[vector["code"]], rid))
        if vector["scope"] == "connection":
            c.closed(server.TIMEOUT)
        else:
            after = server.encode({"type": "ping", "id": rid})
            c.write(after)
            if c.reply()["type"] != "ping_ok":
                raise server.Failed("the connection did not stay usable")
    finally:
        c.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--server", action="append", required=True, metavar="NAME=COMMAND")
    args = parser.parse_args()
    with open(os.path.join(HERE, "vectors.json"), encoding="utf-8") as f:
        data = json.load(f)
    vectors = {v["name"]: v for v in data["valid"] + data["invalid"]}
    hello = bytes.fromhex(vectors["hello"]["hex"])
    token = vectors["hello"]["fields"]["token"]
    chosen = [(v, True) for v in data["valid"] if v["sender"] == "client"]
    chosen += [(v, False) for v in data["invalid"] if v["sender"] == "client"]
    passed = failed = 0
    for given in args.server:
        name, _, command = given.partition("=")
        words = shlex.split(command)
        if not name or not words or not os.path.isfile(words[0]):
            parser.error("--server %s: no such command" % given)
        words[0] = os.path.abspath(words[0])
        root = tempfile.mkdtemp(prefix="dwire-")
        running = server.Server(words, root, ["-data", "data", "-listen", "127.0.0.1:0"], token, None, None)
        try:
            running.listening(False)
            for vector, valid in chosen:
                label = "%s [%s]" % (vector["name"], name)
                try:
                    check(vector, valid, vectors, running, hello)
                    print("PASS %s" % label, flush=True)
                    passed += 1
                except (server.Failed, OSError, KeyError) as e:
                    print("FAIL %s: %s" % (label, e), flush=True)
                    failed += 1
        except server.Failed as e:
            print("FAIL start [%s]: %s" % (name, e), flush=True)
            failed += 1
        finally:
            running.end()
            shutil.rmtree(root, ignore_errors=True)
    print("%d passed, %d failed" % (passed, failed))
    sys.exit(1 if failed or not passed else 0)


if __name__ == "__main__":
    main()
