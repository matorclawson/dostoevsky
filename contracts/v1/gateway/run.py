#!/usr/bin/env python3
"""Runs the gateway contract cases against one or more gateways, from outside. Standard library only.

    python3 contracts/v1/gateway/run.py --gateway rust="PATH/TO/dostoevsky gateway" [--gateway other=COMMAND] [--case NAME]

The held sockets, the way a process is started and stopped and the case rules are those of the server area, whose
runner this one imports. README.md beside the cases describes the steps.
"""
import argparse
import glob
import http.client
import importlib.util
import json
import os
import shlex
import shutil
import signal
import socket
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("server_run", os.path.join(HERE, os.pardir, "server", "run.py"))
server = importlib.util.module_from_spec(spec)
spec.loader.exec_module(server)
Failed, TOKEN, TIMEOUT = server.Failed, server.TOKEN, server.TIMEOUT

PREFIX = "/dostoevsky/client/v1/"
FEATURES = ("inherit",)
START = {"listen", "inherit", "fds", "pid"}
ACTIONS = {"start": START, "start_fails": START | {"name", "skip_on", "stderr_contains"}, "stop": {"signal"}, "switch": set(), "served": set(),
           "hold": {"held", "kind", "path"}, "queue": {"conn", "held", "request"}, "answered": {"conn", "status", "body"},
           "make_dir": {"path", "mode"}, "absent": {"path"}}


def request(kind):
    """One HTTP request of the client API, asking the gateway to close the connection behind its answer."""
    method, target, body = {"read": ("GET", "read?topic=jobs&partition=0&offset=0", b""),
                            "publish": ("POST", "publish?topic=jobs&id=one", b"before")}[kind]
    head = ("%s %s%s HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer %s\r\nConnection: close\r\n"
            "Content-Length: %d\r\n\r\n" % (method, PREFIX, target, TOKEN, len(body)))
    return head.encode() + body


def connect(address, kind):
    s = socket.create_connection(address, timeout=TIMEOUT)
    s.sendall(request(kind))
    return s


def answer(s):
    try:
        response = http.client.HTTPResponse(s)
        response.begin()
        return response.status, response.read()
    except (http.client.HTTPException, OSError) as e:
        raise Failed("invalid or incomplete HTTP answer: %s" % e) from e


class Run:
    def __init__(self, pair, root):
        self.pair, self.root, self.turn = pair, root, 0
        self.gateway, self.others, self.held, self.conns = None, [], {}, {}

    def launch(self, step):
        args, held, pid = ["-data", "data"], None, step.get("pid", "own")
        if "inherit" in step:
            held = self.held[step["inherit"]]
            if pid not in ("own", "other"):
                raise Failed("pid: %r" % pid)
        if "listen" in step:
            args += ["-listen", held.name if step["listen"] == "as held" else step["listen"]]
        elif not held or pid == "other":
            args += ["-listen", "127.0.0.1:0"]
        return server.Server(self.pair[self.turn % 2][1], self.root, args, TOKEN, None, None, held,
                             step.get("fds", "1"), pid)

    def step(self, s):
        do = s["do"]
        if do == "start":
            if self.gateway:
                raise Failed("a gateway is already running")
            self.gateway = self.launch(s)
            # A held unix socket is only ever refused, so a start that listens has a TCP address.
            self.gateway.listening(False)
        elif do == "start_fails":
            if sys.platform in s.get("skip_on", []):
                return
            other = self.launch(s)
            self.others.append(other)
            status = other.wait(TIMEOUT)
            if status <= 0:
                raise Failed("%s: expected a refusal, status %d" % (s.get("name", ""), status))
            if "stderr_contains" in s and s["stderr_contains"] not in other.said():
                raise Failed("%s: expected refusal evidence %r; stderr: %s" %
                             (s.get("name", ""), s["stderr_contains"], other.said()))
        elif do == "stop":
            if self.gateway.process.poll() is not None:
                raise Failed("the gateway had already ended: %s" % self.gateway.said())
            self.gateway.process.send_signal(getattr(signal, "SIG" + s["signal"]))
            status = self.gateway.wait(TIMEOUT)
            if status != 0:
                raise Failed("stopped with status %d: %s" % (status, self.gateway.said()))
            self.gateway.end()
            self.gateway = None
        elif do == "switch":
            if self.gateway:
                raise Failed("switch needs the gateway stopped")
            self.turn += 1
        elif do == "served":
            c = connect(self.gateway.address, "read")
            try:
                status, body = answer(c)
                if status not in (200, 204):
                    raise Failed("a read answered %d %r" % (status, body[:200]))
            finally:
                c.close()
        elif do == "hold":
            self.held[s["held"]] = server.Held(self.root, s["kind"], s.get("path"))
        elif do == "queue":
            # Connect and send the request whether or not a gateway is running: it waits in the held socket.
            if s["conn"] in self.conns:
                self.conns.pop(s["conn"]).close()
            self.conns[s["conn"]] = connect(self.held[s["held"]].address, s["request"])
        elif do == "answered":
            c = self.conns.pop(s["conn"])
            try:
                status, body = answer(c)
            finally:
                c.close()
            if status != s["status"] or ("body" in s and body != s["body"].encode()):
                raise Failed("answered %d %r" % (status, body[:200]))
        elif do == "make_dir":
            p = os.path.join(self.root, s["path"])
            os.mkdir(p)
            os.chmod(p, int(s["mode"], 8))
        elif do == "absent":
            if os.path.lexists(os.path.join(self.root, s["path"])):
                raise Failed("%s exists" % s["path"])

    def end(self):
        for c in self.conns.values():
            c.close()
        for g in self.others + ([self.gateway] if self.gateway else []):
            g.end()
        for held in self.held.values():
            held.close()


def load(path):
    with open(path) as f:
        case = json.load(f)
    server.known(path, case, {"covers", "needs", "steps"})
    if set(case.get("needs", [])) - set(FEATURES):
        raise Failed("%s: needs features from %s" % (path, FEATURES))
    steps = case["steps"]
    if not steps:
        raise Failed("%s: needs steps" % path)
    for s in steps:
        if s.get("do") not in ACTIONS:
            raise Failed("%s: unknown action %r" % (path, s.get("do")))
        server.known("%s %s" % (path, s["do"]), s, ACTIONS[s["do"]] | {"do"})
    if any("inherit" in s for s in steps) != ("inherit" in case.get("needs", [])):
        raise Failed('%s: "needs" and the steps disagree about an inherited socket' % path)
    if any(s["do"] == "start_fails" for s in steps):
        for i, s in enumerate(steps):
            if s["do"] == "start" and (i + 1 == len(steps) or steps[i + 1]["do"] != "served"):
                raise Failed('%s: beside a refusal every "start" is followed by "served"' % path)
    return case


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--gateway", action="append", required=True, metavar="NAME=COMMAND")
    parser.add_argument("--case", action="append")
    parser.add_argument("--lacks", action="append", default=[], metavar="NAME=FEATURE",
                        help="a gateway that does not have a feature yet: its cases that need it print NOT COVERED")
    args = parser.parse_args()
    gateways = []
    for given in args.gateway:
        name, _, command = given.partition("=")
        words = shlex.split(command)
        if not name or not words or not os.path.isfile(words[0]):
            parser.error("--gateway %s: no such command" % given)
        if name in dict(gateways):
            parser.error("--gateway %s: the name %s is given twice" % (given, name))
        gateways.append((name, [os.path.abspath(words[0])] + words[1:]))
    lacks = set()
    for given in args.lacks:
        name, _, feature = given.partition("=")
        if name not in dict(gateways) or feature not in FEATURES:
            parser.error("--lacks %s: not a given gateway and a known feature" % given)
        lacks.add((name, feature))
    available = {os.path.basename(f)[:-5]: f for f in glob.glob(os.path.join(HERE, "cases", "*.json"))}
    unknown = set(args.case or []) - set(available)
    if unknown:
        parser.error("unknown case: %s" % ", ".join(sorted(unknown)))
    passed = failed = uncovered = 0
    for name in sorted(args.case or available):
        case = load(available[name])
        switches = any(s["do"] == "switch" for s in case["steps"])
        pairs = [(a, b) for a in gateways for b in gateways] if switches else [(a, a) for a in gateways]
        for pair in pairs:
            label = "%s [%s%s]" % (name, pair[0][0], " then " + pair[1][0] if switches else "")
            missing = sorted({"%s lacks %s" % (g[0], f) for g in pair for f in case.get("needs", []) if (g[0], f) in lacks})
            if missing:
                print("NOT COVERED %s: %s" % (label, ", ".join(missing)), flush=True)
                uncovered += 1
                continue
            root = tempfile.mkdtemp(prefix="dgw-")
            run = Run(pair, root)
            at = 0
            try:
                for at, s in enumerate(case["steps"]):
                    run.step(s)
                if run.gateway:
                    raise Failed("the case ends with the gateway running")
                print("PASS %s" % label, flush=True)
                passed += 1
            except (Failed, OSError, KeyError, AttributeError, ValueError) as e:
                said = run.gateway.said() if run.gateway else ""
                print("FAIL %s: step %d %s: %s %s" % (label, at, case["steps"][at]["do"], e, said), flush=True)
                failed += 1
            finally:
                run.end()
                shutil.rmtree(root, ignore_errors=True)
    print("%d passed, %d failed%s" % (passed, failed, ", %d NOT COVERED" % uncovered if uncovered else ""))
    sys.exit(1 if failed or not passed else 0)


if __name__ == "__main__":
    main()
