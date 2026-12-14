#!/usr/bin/env python3
"""Runs the server contract cases against one or more servers, from outside. Standard library only, plus the openssl
command for the cases that use TLS.

    python3 contracts/v1/server/run.py --server go=PATH/TO/dostoevsky-server [--server other="PATH serve"] [--case NAME]

A server is a command that takes the flags of dostoevsky-server and prints "listening ADDRESS (tls=BOOL)" on standard
output once it accepts connections. A case with a "switch" step runs once per ordered pair (first, second) of servers on
one store directory; every other case runs once per server. Each run is repeated per storage format the case lists.
README.md beside the cases describes the steps.
"""
import argparse
import base64
import glob
import json
import os
import queue
import shlex
import shutil
import signal
import socket
import ssl
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import types

HERE = os.path.dirname(os.path.abspath(__file__))
TOKEN = "0123456789abcdef0123456789abcdef"
FORMATS = ("legacy", "segmented")
CONNECTIONS = 1000  # what fill_waits may open: the default cap of 1,024 less room for the case's own
FEATURES = ("tls", "inherit")  # what a case may need and a server may be declared to lack
TIMEOUT = 20
MAX_BODY = 1056768
HEADER = struct.Struct("<IBBI")
# Gives a server a socket the runner holds, as descriptor 3. It replaces itself with the server, so LISTEN_PID can
# name the server's own process.
HANDOVER = """import os, sys
given = int(sys.argv[1])
if given != 3:
    os.dup2(given, 3)
    os.close(given)
os.set_inheritable(3, True)
os.environ["LISTEN_PID"] = str(os.getpid()) if sys.argv[2] == "own" else "1"
os.execv(sys.argv[3], sys.argv[3:])
"""
TYPES = {"publish": 0x01, "read": 0x02, "position": 0x03, "commit": 0x04, "ping": 0x05}
REPLIES = {0x81: "publish_ok", 0x82: "read_ok", 0x83: "position_ok", 0x84: "commit_ok", 0x85: "ping_ok", 0xFF: "error"}
CODES = {1: "invalid", 2: "unauthorized", 3: "conflict", 4: "wrong_owner", 5: "expired", 6: "limit", 7: "closed",
         8: "timeout", 9: "canceled", 10: "storage_failure", 11: "protocol", 12: "unsupported_version"}
# Every action and the keys it takes besides "do".
ACTIONS = {
    "start": {"args", "unix", "tls", "listen", "token", "inherit", "fds", "pid"},
    "start_fails": {"args", "unix", "tls", "listen", "token", "inherit", "fds", "pid", "name", "skip_on", "stderr_contains"},
    "hold": {"held", "kind", "path"}, "queue": {"conn", "held"}, "welcomed": {"conn"}, "absent": {"path"},
    "stop": {"signal", "status"}, "switch": set(), "dial": {"conn"}, "connect": {"conn"}, "connect_many": {"prefix", "count"},
    "hello": {"conn", "version", "token", "welcome"}, "send": {"conn", "frames"}, "expect": {"conn", "replies", "any_order", "ignore"},
    "call": {"conn", "frame", "reply"}, "served": set(), "until": {"conn", "frame", "reply", "refused", "within_ms"},
    "closed": {"conn", "after_ms", "within_ms"}, "quiet": {"conn", "ms"}, "close": {"conn"}, "sleep_ms": {"ms"},
    "fill_waits": {"prefix", "count", "per_connection", "topic"}, "make_dir": {"path", "mode"},
    "make_file": {"path", "content"}, "is": {"path", "kind", "mode", "content"}, "set_mode": {"path", "mode"},
    "remove": {"path"}, "plaintext_refused": {"within_ms"}, "release_waits": {"topic", "value"},
}
FRAME_KEYS = {"type", "id", "topic", "partition", "offset", "wait_ms", "group", "expected", "key", "mid", "value",
              "value_size", "fill", "state", "hex"}
REPLY_KEYS = {"type", "id", "code", "partition", "offset", "found", "next", "state", "value", "value_size", "fill", "key", "mid"}


class Failed(Exception):
    pass


def known(what, given, allowed):
    if set(given) - allowed:
        raise Failed("%s: unknown keys %s" % (what, sorted(set(given) - allowed)))


def str8(s):
    b = s.encode()
    return bytes([len(b)]) + b


def str16(s):
    b = s.encode()
    return struct.pack("<H", len(b)) + b


def value_of(f, key="value"):
    if key == "value" and "value_size" in f:
        return f.get("fill", "x").encode() * f["value_size"]
    return f.get(key, "").encode()


def encode(f):
    known("frame", f, FRAME_KEYS)
    if "hex" in f:
        return bytes.fromhex(f["hex"])
    t = f["type"]
    if t == "publish":
        body = str8(f["topic"]) + str16(f.get("key", "")) + str16(f.get("mid", "")) + value_of(f)
    elif t == "read":
        body = str8(f["topic"]) + struct.pack("<HQH", f.get("partition", 0), f.get("offset", 0), f.get("wait_ms", 0))
    elif t == "position":
        body = str8(f["topic"]) + struct.pack("<H", f.get("partition", 0)) + str8(f["group"])
    elif t == "commit":
        body = (str8(f["topic"]) + struct.pack("<H", f.get("partition", 0)) + str8(f["group"])
                + struct.pack("<Q", f.get("expected", 0)) + value_of(f, "state"))
    elif t == "ping":
        body = b""
    else:
        raise Failed("unknown frame type %r" % t)
    return HEADER.pack(len(body), TYPES[t], 0, f["id"]) + body


def decode(kind, body):
    """The fields of a reply body. A reply that does not parse fails the case."""
    name = REPLIES.get(kind)
    r = {"type": name}
    try:
        if name == "publish_ok":
            r["partition"], r["offset"] = struct.unpack("<HQ", body)
        elif name == "read_ok":
            r["found"] = {0: False, 1: True}[body[0]]
            if r["found"]:
                r["partition"], r["offset"], r["time"] = struct.unpack_from("<HQq", body, 1)
                at = 19
                for field, size in (("key", 2), ("mid", 2)):
                    n = int.from_bytes(body[at:at + size], "little")
                    at += size
                    assert at + n <= len(body)
                    r[field] = body[at:at + n].decode()
                    at += n
                r["value"] = body[at:]
            else:
                assert len(body) == 1
        elif name == "position_ok":
            r["next"] = struct.unpack_from("<Q", body)[0]
            r["state"] = body[8:]
        elif name in ("commit_ok", "ping_ok"):
            assert not body
        elif name == "error":
            assert len(body) == 1
            r["code"] = CODES[body[0]]
        else:
            raise Failed("reply of unknown type 0x%02x" % kind)
    except (AssertionError, KeyError, IndexError, struct.error, UnicodeDecodeError):
        raise Failed("reply of type %s does not parse: %s" % (name, body[:64].hex()))
    return r


def matches(want, got):
    known("reply", want, REPLY_KEYS)
    for k, v in want.items():
        if k == "value_size":
            if got.get("value") != want.get("fill", "x").encode() * v:
                return False
            continue
        if k == "fill":
            continue
        have = got.get(k)
        if k in ("value", "state"):
            v = v.encode()
        if have != v or type(have) is not type(v):
            return False
    return True


def shown(r):
    return {k: (v if not isinstance(v, bytes) or len(v) <= 64 else "%d bytes" % len(v)) for k, v in r.items()}


def accepted(w):
    """A WELCOME a client of version 1 may go on with (docs/wire-v1.md); the window sizes are the server's choice."""
    if (w["status"], w["version"], w["max_body"]) != (0, 1, MAX_BODY) or w["window"] < 1 or w["window_bytes"] < MAX_BODY + 10:
        raise Failed("welcome %s" % w)


def hello_bytes(version, token):
    t = token.encode()
    return b"DSTV" + struct.pack("<HHH", version, 0, len(t)) + t


class Connection:
    def __init__(self, server, plain=False):
        family = socket.AF_UNIX if server.unix else socket.AF_INET
        s = socket.socket(family, socket.SOCK_STREAM)
        s.settimeout(TIMEOUT)
        try:
            s.connect(server.address)
            if server.context and not plain:
                s = server.context.wrap_socket(s, server_hostname="127.0.0.1")
        except BaseException:
            s.close()
            raise
        self.sock = s

    def write(self, b, wait=TIMEOUT):
        self.sock.settimeout(max(wait, 0.001))
        try:
            self.sock.sendall(b)
        except socket.timeout:
            raise Failed("write timed out")
        except OSError:
            pass  # the server closed; the step that reads says what it sent first

    def some(self, n, wait):
        """Up to n bytes; b"" when the server has closed; None when nothing came within wait seconds."""
        self.sock.settimeout(max(wait, 0.001))
        try:
            return self.sock.recv(n)
        except socket.timeout:
            return None
        except (ConnectionError, ssl.SSLError):
            return b""

    def exactly(self, n, wait=TIMEOUT):
        out, end = b"", time.monotonic() + wait
        while len(out) < n:
            b = self.some(n - len(out), end - time.monotonic())
            if b is None:
                raise Failed("timed out after %d of %d bytes" % (len(out), n))
            if not b:
                raise Failed("closed after %d of %d bytes" % (len(out), n))
            out += b
        return out

    def reply(self, wait=TIMEOUT):
        end = time.monotonic() + wait
        length, kind, flags, rid = HEADER.unpack(self.exactly(HEADER.size, wait))
        if flags or length > MAX_BODY:
            raise Failed("reply header: length %d, flags %d" % (length, flags))
        r = decode(kind, self.exactly(length, end - time.monotonic()))
        r["id"] = rid
        return r

    def everything(self, within):
        """All the bytes the server sends until it closes, which it must do within the time given."""
        out, end = b"", time.monotonic() + within
        while len(out) <= 65536:
            b = self.some(4096, end - time.monotonic())
            if b is None:
                raise Failed("still open after %.1f s" % within)
            if not b:
                return out
            out += b
        raise Failed("more than 64 KiB instead of a close")

    def hello(self, version, token):
        self.write(hello_bytes(version, token))
        return self.welcome()

    def welcome(self):
        magic, status, version, max_body, window, window_bytes = struct.unpack("<4sBHIHI", self.exactly(17))
        if magic != b"DSTV":
            raise Failed("welcome magic %r" % magic)
        return {"status": status, "version": version, "max_body": max_body, "window": window, "window_bytes": window_bytes}

    def dial(self, token=TOKEN):
        w = self.hello(1, token)
        accepted(w)
        self.window = w["window"]

    def closed(self, within, after=0.0):
        """Requires that the server closes, sending nothing more, no sooner than after and no later than within."""
        start = time.monotonic()
        b = self.some(1, within)
        if b is None:
            raise Failed("still open after %.1f s" % within)
        if b:
            raise Failed("received a byte instead of the close")
        if time.monotonic() - start < after:
            raise Failed("closed after %.1f s, before %.1f s" % (time.monotonic() - start, after))

    def close(self):
        self.sock.close()


class Server:
    """One running server process."""

    def __init__(self, command, root, args, token, unix, context, held=None, fds="1", pid="own"):
        self.unix, self.context, self.address = unix, context, None
        self.must_name = held.name if held and pid == "own" else None
        self.must_not_name = held.name if held and pid == "other" else None
        self.errors = tempfile.TemporaryFile()
        env = dict(os.environ, DOSTOEVSKY_TOKEN=token)
        for name in ("LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"):
            env.pop(name, None)
        run, pass_fds = command + args, ()
        if held:
            env["LISTEN_FDS"] = fds
            run = [sys.executable, "-I", "-c", HANDOVER, str(held.fileno()), pid] + run
            pass_fds = (held.fileno(),)
        self.process = subprocess.Popen(run, cwd=root, env=env, stdin=subprocess.DEVNULL, pass_fds=pass_fds,
                                        stdout=subprocess.PIPE, stderr=self.errors, start_new_session=True)
        self.lines = queue.Queue()
        threading.Thread(target=self.drain, daemon=True).start()

    def drain(self):
        for line in self.process.stdout:
            self.lines.put(line.decode("utf-8", "replace"))
        self.lines.put(None)

    def said(self):
        self.errors.seek(0)
        return self.errors.read().decode("utf-8", "replace")[-2000:]

    def listening(self, tls):
        try:
            line = self.lines.get(timeout=TIMEOUT)
        except queue.Empty:
            raise Failed("no listening line within %d s: %s" % (TIMEOUT, self.said()))
        if line is None:
            raise Failed("ended before listening: %s" % self.said())
        words = line.split()
        if len(words) != 3 or words[0] != "listening" or words[2] != "(tls=%s)" % ("true" if tls else "false"):
            raise Failed("listening line %r" % line)
        if self.must_name and words[1] != self.must_name:
            raise Failed("listening line %r does not name the inherited socket, %s" % (line, self.must_name))
        if self.must_not_name and words[1] == self.must_not_name:
            raise Failed("listening line %r names a socket meant for another process" % line)
        if self.unix:
            self.address = self.unix
        else:
            host, port = words[1].rsplit(":", 1)
            host = host.strip("[]")
            self.address = ("127.0.0.1" if host in ("0.0.0.0", "::") else host, int(port))

    def wait(self, seconds):
        try:
            return self.process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            raise Failed("still running after %d s" % seconds)

    def end(self):
        try:
            os.killpg(self.process.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        self.process.wait()
        self.errors.close()


class Held:
    """A descriptor the runner keeps open while servers come and go."""

    def __init__(self, root, kind, path):
        self.unix, self.address, self.file, self.socket = None, None, None, None
        if kind == "file":
            self.file = tempfile.TemporaryFile(dir=root)
            self.name = None
            return
        if kind == "unix":
            self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.unix = self.address = self.name = os.path.join(root, path)
            self.socket.bind(self.address)
            os.chmod(self.address, 0o600)
        elif kind in ("tcp", "tcp every address", "tcp not listening", "udp"):
            self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM if kind == "udp" else socket.SOCK_STREAM)
            self.socket.bind(("0.0.0.0" if kind == "tcp every address" else "127.0.0.1", 0))
            host, port = self.socket.getsockname()
            self.address, self.name = ("127.0.0.1", port), "%s:%d" % (host, port)
        else:
            raise Failed("hold: unknown kind %r" % kind)
        if kind not in ("udp", "tcp not listening"):
            self.socket.listen(64)

    def fileno(self):
        return (self.socket or self.file).fileno()

    def close(self):
        (self.socket or self.file).close()


class Run:
    def __init__(self, case, pair, form, root):
        self.case, self.pair, self.form, self.root = case, pair, form, root
        self.turn = 0
        self.server = None
        self.others = []
        self.conns = {}
        self.pem = None
        self.waits = []
        self.held = {}

    def certificate(self):
        if not self.pem:
            if not shutil.which("openssl"):
                raise Failed("this case needs the openssl command")
            cert, key = os.path.join(self.root, "cert.pem"), os.path.join(self.root, "key.pem")
            config = os.path.join(self.root, "openssl.cnf")
            with open(config, "w") as f:
                f.write("[req]\ndistinguished_name=d\nx509_extensions=x\nprompt=no\n[d]\nCN=localhost\n"
                        "[x]\nsubjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:TRUE\n"
                        "keyUsage=critical,digitalSignature,keyCertSign\nextendedKeyUsage=serverAuth\n")
            done = subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
                                   "-pkeyopt", "ec_param_enc:named_curve",
                                   "-nodes", "-days", "2", "-config", config, "-keyout", key, "-out", cert],
                                  capture_output=True, timeout=TIMEOUT)
            if done.returncode:
                raise Failed("openssl: %s" % done.stderr.decode("utf-8", "replace"))
            self.pem = (cert, key)
        return self.pem

    def launch(self, step):
        args = ["-data", "data"]
        if self.form == "segmented":
            args.append("-segmented")
        unix = context = held = None
        pid = step.get("pid", "own")
        if "inherit" in step:
            held = self.held[step["inherit"]]
            if pid not in ("own", "other"):
                raise Failed("pid: %r" % pid)
        if "unix" in step:
            unix = os.path.join(self.root, step["unix"])
            args += ["-unix", unix]
        elif "listen" in step:
            args += ["-listen", held.name if step["listen"] == "as held" else step["listen"]]
        elif not held or pid == "other":
            args += ["-listen", "127.0.0.1:0"]
        if held and pid == "own":
            unix = held.unix
        tls = step.get("tls")
        if tls:
            cert, key = self.certificate()
            if tls not in (True, "certificate only", "key only"):
                raise Failed("tls: %r" % tls)
            args += ["-tls-cert", cert] if tls != "key only" else []
            args += ["-tls-key", key] if tls != "certificate only" else []
            context = ssl.create_default_context(cafile=cert)
        args += step.get("args", [])
        command = self.pair[self.turn % 2][1]
        return Server(command, self.root, args, step.get("token", TOKEN), unix, context, held, step.get("fds", "1"), pid)

    def conn(self, name):
        if name not in self.conns:
            raise Failed("no connection %r" % name)
        return self.conns[name]

    def open(self, name):
        if name in self.conns:
            self.conns.pop(name).close()
        self.conns[name] = Connection(self.server)
        return self.conns[name]

    def call(self, c, frame, wait=TIMEOUT):
        end = time.monotonic() + wait
        c.write(encode(frame), wait)
        r = c.reply(end - time.monotonic())
        if "id" in frame and r["id"] != frame["id"]:
            raise Failed("sent request %d, reply %s" % (frame["id"], shown(r)))
        return r

    def step(self, s):
        do = s["do"]
        known(do, s, ACTIONS[do] | {"do"})
        if do == "start":
            if self.server:
                raise Failed("a server is already running")
            self.server = self.launch(s)
            self.token = s.get("token", TOKEN)
            self.server.listening(bool(s.get("tls")))
        elif do == "hold":
            self.held[s["held"]] = Held(self.root, s["kind"], s.get("path"))
        elif do == "queue":
            # Connect and say HELLO whether or not a server is running: the connection waits in the held socket.
            held = self.held[s["held"]]
            if s["conn"] in self.conns:
                self.conns.pop(s["conn"]).close()
            c = Connection(types.SimpleNamespace(unix=held.unix, address=held.address, context=None))
            self.conns[s["conn"]] = c
            c.write(hello_bytes(1, TOKEN))
        elif do == "welcomed":
            c = self.conn(s["conn"])
            w = c.welcome()
            accepted(w)
            c.window = w["window"]
        elif do == "absent":
            if os.path.lexists(os.path.join(self.root, s["path"])):
                raise Failed("%s exists" % s["path"])
        elif do == "served":
            c = Connection(self.server)
            try:
                c.dial(self.token)
                r = self.call(c, {"type": "ping", "id": 1})
                if r["type"] != "ping_ok":
                    raise Failed("ping answered %s" % shown(r))
            finally:
                c.close()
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
            sig = getattr(signal, "SIG" + s["signal"])
            if self.server.process.poll() is not None:
                raise Failed("the server had already ended, status %d: %s" % (self.server.process.returncode, self.server.said()))
            self.server.process.send_signal(sig)
            status = self.server.wait(TIMEOUT)
            want = s.get("status", -sig if sig == signal.SIGKILL else 0)
            if status != want:
                raise Failed("stopped with status %d, expected %d: %s" % (status, want, self.server.said()))
            self.server.end()
            self.server = None
        elif do == "switch":
            if self.server:
                raise Failed("switch needs the server stopped")
            self.turn += 1
        elif do == "dial":
            self.open(s["conn"]).dial()
        elif do == "connect":
            self.open(s["conn"])
        elif do == "connect_many":
            for i in range(s["count"]):
                self.open("%s%d" % (s["prefix"], i))
        elif do == "hello":
            w = self.conn(s["conn"]).hello(s["version"], s.get("token", TOKEN))
            for k, v in s["welcome"].items():
                if w[k] != v:
                    raise Failed("welcome %s, expected %s" % (w, s["welcome"]))
            if not w["status"] and s["version"] >= 1:
                accepted(w)
            if w["status"] and any(w[k] for k in ("version", "max_body", "window", "window_bytes")):
                raise Failed("a refusal carries values: %s" % w)
        elif do == "send":
            self.conn(s["conn"]).write(b"".join(encode(f) for f in s["frames"]))
        elif do == "expect":
            c, left = self.conn(s["conn"]), list(s["replies"])
            while left:
                r = c.reply()
                candidates = left if s.get("any_order") else left[:1]
                found = next((w for w in candidates if matches(w, r)), None)
                if found is None:
                    if any(matches(w, r) for w in s.get("ignore", [])):
                        continue
                    raise Failed("reply %s, expected %s" % (shown(r), candidates))
                left.remove(found)
        elif do == "call":
            r = self.call(self.conn(s["conn"]), s["frame"])
            if not matches(s["reply"], r):
                raise Failed("reply %s, expected %s" % (shown(r), s["reply"]))
        elif do == "until":
            c, end = self.conn(s["conn"]), time.monotonic() + s["within_ms"] / 1000
            while True:
                left = end - time.monotonic()
                if left <= 0:
                    raise Failed("no %s within %d ms" % (s["reply"], s["within_ms"]))
                r = self.call(c, s["frame"], left)
                if matches(s["reply"], r) and time.monotonic() <= end:
                    break
                if not matches(s["refused"], r):
                    raise Failed("reply %s, expected %s" % (shown(r), s["reply"]))
                time.sleep(0.01)
        elif do == "closed":
            self.conn(s["conn"]).closed(s.get("within_ms", 10000) / 1000, s.get("after_ms", 0) / 1000)
        elif do == "quiet":
            b = self.conn(s["conn"]).some(1, s["ms"] / 1000)
            if b is not None:
                raise Failed("expected silence, got %s" % ("a close" if not b else "a byte"))
        elif do == "close":
            self.conns.pop(s["conn"]).close()
        elif do == "sleep_ms":
            time.sleep(s["ms"] / 1000)
        elif do == "fill_waits":
            # count reads that wait for a record of an empty topic, no more on a connection than per_connection or than
            # the window the server advertised leaves beside a ping. The ping behind them is answered once the server
            # has taken the frames in; the protocol cannot show that each read has begun to wait.
            left, i = s["count"], 0
            while left:
                if i == CONNECTIONS:
                    raise Failed("%d waiting reads do not fit in %d connections of this server's window" % (s["count"], i))
                c = self.open("%s%d" % (s["prefix"], i))
                c.dial()
                n = min(left, s["per_connection"], c.window - 1)
                if n < 1:
                    raise Failed("a window of %d leaves no room for a read beside a ping" % c.window)
                reads = [encode({"type": "read", "id": j + 1, "topic": s["topic"], "wait_ms": 30000}) for j in range(n)]
                c.write(b"".join(reads) + encode({"type": "ping", "id": n + 1}))
                r = c.reply()
                if (r["type"], r["id"]) != ("ping_ok", n + 1):
                    raise Failed("while filling waits: %s" % shown(r))
                self.waits.append((c, n))
                left, i = left - n, i + 1
        elif do == "release_waits":
            # The caller has just published to the awaited topic. Each read counted by fill_waits must now be answered
            # with that record: one that had been refused, or had ended, would have said something else.
            if not self.waits:
                raise Failed("no waits to release")
            for c, n in self.waits:
                ids = set()
                for _ in range(n):
                    r = c.reply()
                    if not matches({"type": "read_ok", "found": True, "offset": 0, "value": s["value"]}, r):
                        raise Failed("a counted wait was answered %s" % shown(r))
                    ids.add(r["id"])
                if ids != set(range(1, n + 1)):
                    raise Failed("%d of %d waits answered" % (len(ids), n))
            self.waits = []
        elif do == "plaintext_refused":
            c = Connection(self.server, plain=True)
            try:
                c.write(hello_bytes(1, TOKEN))
                got = c.everything(s["within_ms"] / 1000)
                if b"DSTV" in got:
                    raise Failed("a plaintext HELLO got a WELCOME: %s" % got[:32].hex())
            finally:
                c.close()
        elif do == "set_mode":
            os.chmod(os.path.join(self.root, s["path"]), int(s["mode"], 8))
        elif do == "remove":
            os.remove(os.path.join(self.root, s["path"]))
        elif do == "make_dir":
            p = os.path.join(self.root, s["path"])
            os.mkdir(p)
            os.chmod(p, int(s["mode"], 8))
        elif do == "make_file":
            with open(os.path.join(self.root, s["path"]), "w") as f:
                f.write(s["content"])
        elif do == "is":
            p = os.path.join(self.root, s["path"])
            info = os.lstat(p)
            kinds = {"socket": stat.S_ISSOCK, "dir": stat.S_ISDIR, "file": stat.S_ISREG}
            if not kinds[s["kind"]](info.st_mode):
                raise Failed("%s is not a %s" % (s["path"], s["kind"]))
            if "mode" in s and stat.S_IMODE(info.st_mode) != int(s["mode"], 8):
                raise Failed("%s has mode %o, expected %s" % (s["path"], stat.S_IMODE(info.st_mode), s["mode"]))
            if "content" in s:
                with open(p) as f:
                    if f.read() != s["content"]:
                        raise Failed("%s changed" % s["path"])

    def end(self):
        for c in self.conns.values():
            c.close()
        for s in self.others + ([self.server] if self.server else []):
            s.end()
        for held in self.held.values():
            held.close()


def load(path):
    with open(path) as f:
        case = json.load(f)
    known(path, case, {"covers", "formats", "needs", "steps"})
    needs = case.get("needs", [])
    if set(needs) - set(FEATURES):
        raise Failed("%s: needs features from %s" % (path, FEATURES))
    # A case that uses TLS says so, so that no server can be excused from a case by accident or fail one unannounced.
    if any(s.get("tls") for s in case["steps"]) != ("tls" in needs):
        raise Failed('%s: "needs" and the steps disagree about tls' % path)
    if any("inherit" in s for s in case["steps"]) != ("inherit" in needs):
        raise Failed('%s: "needs" and the steps disagree about an inherited socket' % path)
    if not case["steps"] or not case["formats"] or set(case["formats"]) - set(FORMATS):
        raise Failed("%s: needs steps and formats from %s" % (path, FORMATS))
    for s in case["steps"]:
        if s.get("do") not in ACTIONS:
            raise Failed("%s: unknown action %r" % (path, s.get("do")))
        known("%s %s" % (path, s["do"]), s, ACTIONS[s["do"]] | {"do"})
    steps = case["steps"]
    if any(s["do"] == "start_fails" for s in steps):
        for i, s in enumerate(steps):
            if s["do"] == "start" and (i + 1 == len(steps) or steps[i + 1]["do"] != "served"):
                raise Failed('%s: beside a refusal every "start" is followed by "served"' % path)
    return case


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--server", action="append", required=True, metavar="NAME=COMMAND")
    parser.add_argument("--case", action="append")
    parser.add_argument("--lacks", action="append", default=[], metavar="NAME=FEATURE",
                        help="a server that does not have a feature yet: its cases that need it print NOT COVERED")
    args = parser.parse_args()
    servers = []
    for given in args.server:
        name, _, command = given.partition("=")
        words = shlex.split(command)
        if not name or not words or not os.path.isfile(words[0]):
            parser.error("--server %s: no such command" % given)
        if name in dict(servers):
            parser.error("--server %s: the name %s is given twice" % (given, name))
        servers.append((name, [os.path.abspath(words[0])] + words[1:]))
    lacks = set()
    for given in args.lacks:
        name, _, feature = given.partition("=")
        if name not in dict(servers) or feature not in FEATURES:
            parser.error("--lacks %s: not a given server and a known feature" % given)
        lacks.add((name, feature))
    available = {os.path.basename(f)[:-5]: f for f in glob.glob(os.path.join(HERE, "cases", "*.json"))}
    unknown = set(args.case or []) - set(available)
    if unknown:
        parser.error("unknown case: %s" % ", ".join(sorted(unknown)))
    passed = failed = uncovered = 0
    for name in sorted(args.case or available):
        case = load(available[name])
        switches = any(s["do"] == "switch" for s in case["steps"])
        pairs = [(a, b) for a in servers for b in servers] if switches else [(a, a) for a in servers]
        for form in case["formats"]:
            for pair in pairs:
                label = "%s [%s, %s%s]" % (name, form, pair[0][0], " then " + pair[1][0] if switches else "")
                missing = sorted({"%s lacks %s" % (s[0], f) for s in pair for f in case.get("needs", []) if (s[0], f) in lacks})
                if missing:
                    print("NOT COVERED %s: %s" % (label, ", ".join(missing)), flush=True)
                    uncovered += 1
                    continue
                root = tempfile.mkdtemp(prefix="dsrv-")
                run = Run(case, pair, form, root)
                at = 0
                try:
                    for at, s in enumerate(case["steps"]):
                        run.step(s)
                    if run.server:
                        raise Failed("the case ends with the server running")
                    print("PASS %s" % label, flush=True)
                    passed += 1
                except (Failed, OSError, KeyError, AttributeError) as e:
                    said = run.server.said() if run.server else ""
                    print("FAIL %s: step %d %s: %s %s" % (label, at, case["steps"][at]["do"], e, said), flush=True)
                    failed += 1
                finally:
                    run.end()
                    shutil.rmtree(root, ignore_errors=True)
    print("%d passed, %d failed%s" % (passed, failed, ", %d NOT COVERED" % uncovered if uncovered else ""))
    sys.exit(1 if failed or not passed else 0)


if __name__ == "__main__":
    main()
