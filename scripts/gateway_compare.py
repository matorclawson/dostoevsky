#!/usr/bin/env python3
"""Runs the gateway of each engine, sends both the same HTTP requests, and compares what they answer.

  gateway_compare.py --go BIN --rust BIN
  gateway_compare.py --selftest

For every case each engine's dostoevsky-gateway is started on a new directory and a port of its own on 127.0.0.1, is
sent the case's requests as the bytes written here, one connection for each unless the case says otherwise, and is
ended with SIGTERM. Then the OTHER engine's gateway is started on the directory the first one wrote, and what the case
published and committed is read back through it. What must be equal between the engines: every answer, byte for byte
(the status line, the headers in their order, the body), whether the server closes the connection after it, the exit
status of the gateway, and what is read back. Two things are made equal before comparing, because they differ from
run to run in one engine too: the Date header, and the Dostoevsky-Time header of a record.

The second part runs each gateway with arguments it refuses, and compares the exit status, standard output and
standard error, after the time of day that begins a line of Go's log is taken out.

A case whose arguments begin with +tls is run with a certificate, as server_compare.py says. A client there names
no protocol: a client that names h2 is given it by Go's gateway, and the Rust gateway has no HTTP/2.

An answer is read by its own framing, and bytes that follow it are kept for the next answer of the connection. That
reading is checked first, against the same bytes split into reads in every way; --selftest runs that check alone.

It needs to listen on 127.0.0.1; the check of the reading does not.
Exit status: 0 every case is the same in both engines, 1 a case differs, 2 the comparison could not be made.
"""
import argparse
import errno
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server_compare as sc  # noqa: E402

# Seconds a connection waits for an answer: longer than the 40 s a gateway waits for a body that does not come.
WAIT = 60

TOKEN = sc.TOKEN
V1 = b"/dostoevsky/client/v1/"
MAX_VALUE = sc.MAX_VALUE


class Gateway(sc.Server):
    """One engine's gateway on a directory, on a port the system chose."""

    def start(self, binary, root, extra):
        self.process = subprocess.Popen(
            [binary, "-listen", "127.0.0.1:0", "-data", os.path.join(root, "store"), *self.arguments(root, extra)],
            env={"DOSTOEVSKY_TOKEN": TOKEN.decode(), "PATH": os.environ.get("PATH", "")},
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        line = self.first_line()
        found = re.match(rb"listening 127\.0\.0\.1:(\d+) \(tls=(false|true)\)\n$", line)
        if not found or not line.endswith(self.says()):
            raise sc.NotStarted(repr(line))
        self.port = int(found.group(1))

    def connect(self):
        c = socket.create_connection(("127.0.0.1", self.port), timeout=WAIT)
        return self.secure(c)


def request(method, target, body=None, auth=TOKEN, headers=(), version=b"HTTP/1.1", close=True):
    """The bytes of one request. `body` None sends no Content-Length."""
    lines = [method + b" " + target + b" " + version, b"Host: gateway"]
    if auth is not None:
        lines.append(b"Authorization: Bearer " + auth)
    if body is not None:
        lines.append(b"Content-Length: %d" % len(body))
    if close:
        lines.append(b"Connection: close")
    lines.extend(headers)
    return b"\r\n".join(lines) + b"\r\n\r\n" + (body or b"")


SCRUBBED = re.compile(rb"^(Date|Dostoevsky-Time): [^\r]*", re.M | re.I)


class Answers:
    """The answers on one connection, one at a time. What was received and belongs to a later answer is kept for
    it, so that an answer is the same however the bytes were split into reads or joined."""

    def __init__(self, c):
        self.c = c
        self.kept = b""
        self.over = False
        # How the connection ended, once it has: "closed" in order, "reset" when the server threw it away, and
        # over TLS "closed, the session not closed" when it ended without the session's closing.
        self.end = None

    def more(self):
        """Receives more. False when the connection has ended; how it ended is kept, since a reset is not a close."""
        if self.over:
            return False
        try:
            got = self.c.recv(65536)
        except (ConnectionResetError, BrokenPipeError):
            self.over, self.end = True, "reset"
            return False
        except ssl.SSLEOFError:
            self.over, self.end = True, "closed, the session not closed"
            return False
        if not got:
            self.over, self.end = True, "closed"
            return False
        self.kept += got
        return True

    def cut(self):
        """The mark for an answer that the end of the connection cut short."""
        return b"<reset>" if self.end == "reset" else b"<cut>"

    def rest(self):
        """Everything that still comes until the connection ends or is quiet for a moment. For an answer whose
        end cannot be found: nothing after it on this connection can be told apart from it."""
        self.c.settimeout(0.5)
        try:
            while self.more():
                pass
        except socket.timeout:
            self.over, self.end = True, "open"
        finally:
            self.c.settimeout(WAIT)
        return self.take(len(self.kept))

    def until(self, mark, start=0):
        """Where `mark` ends in what is kept, looking from `start`; None when the connection ends without it."""
        while True:
            at = self.kept.find(mark, start)
            if at >= 0:
                return at + len(mark)
            # A mark may lie across two reads.
            start = max(start, len(self.kept) - len(mark) + 1)
            if not self.more():
                return None

    def have(self, count):
        """Has `count` bytes kept; False when the connection ends before that."""
        while len(self.kept) < count:
            if not self.more():
                return False
        return True

    def take(self, count):
        taken, self.kept = self.kept[:count], self.kept[count:]
        return taken

    def chunks(self):
        """How many bytes the chunks at the start of what is kept take, to the end of the trailers; None when the
        connection ends before that. When the chunks are not chunks, what is wrong with them, as text."""
        at = 0
        while True:
            line_end = self.until(b"\r\n", at)
            if line_end is None:
                return None
            size = self.kept[at:line_end - 2].split(b";")[0].strip()
            if not re.fullmatch(rb"[0-9A-Fa-f]{1,16}", size):
                return "a chunk size that is none"
            if int(size, 16) == 0:
                # The trailers, to the empty line.
                at = line_end
                while True:
                    line_end = self.until(b"\r\n", at)
                    if line_end is None:
                        return None
                    if line_end - at == 2:
                        return line_end
                    at = line_end
            at = line_end + int(size, 16) + 2
            if not self.have(at):
                return None
            if self.kept[at - 2:at] != b"\r\n":
                return "a chunk that does not end with its line"

    def one(self, head_only=False):
        """One answer: its head with the times taken out, and its body. "closed" when the server closed instead;
        what came, and "<cut>", when it closed in the middle."""
        head_end = self.until(b"\r\n\r\n")
        if head_end is None:
            return self.take(len(self.kept)) + self.cut() if self.kept else self.end
        raw = self.take(head_end)[:-4]
        head = SCRUBBED.sub(lambda m: m.group(1) + b": <time>", raw) + b"\r\n\r\n"
        length = re.search(rb"^Content-Length: (\d+)\r?$", raw, re.M | re.I)
        chunked = re.search(rb"^Transfer-Encoding: chunked\r?$", raw, re.M | re.I)
        status = (raw.split(b" ", 2) + [b"", b""])[1]
        if head_only or status in (b"204", b"304") or status[:1] == b"1":
            return head
        if chunked:
            count = self.chunks()
        elif length:
            count = int(length.group(1)) if self.have(int(length.group(1))) else None
        else:
            # Neither: the body is what comes before the connection ends.
            while self.more():
                pass
            count = len(self.kept)
        if count is None:
            return head + self.take(len(self.kept)) + self.cut()
        if isinstance(count, str):
            # Where the next answer begins cannot be known. Everything the server still sends is this answer's,
            # with what is wrong; how the connection ended is asked after it as after any answer.
            return head + self.rest() + b"<" + count.encode() + b">"
        return head + self.take(count)

    def final(self, head_only=False):
        """The answers to one request: the answer, and when that one only asks for the body, the one after it."""
        answers = [self.one(head_only)]
        if isinstance(answers[0], bytes) and answers[0].startswith(b"HTTP/1.1 100 "):
            answers.append(self.one(head_only))
        return answers

    def ended(self):
        """How the connection ended: "closed", and over TLS whether the session was closed first; "reset" when the
        server threw it away; "open" when nothing came within a moment; "more bytes" when bytes that belong to no
        answer asked for are there."""
        if self.kept:
            return "more bytes"
        if self.over:
            return self.end
        self.c.settimeout(0.5)
        try:
            return "more bytes" if self.more() else self.end
        except socket.timeout:
            return "open"
        finally:
            self.c.settimeout(WAIT)


class Pieces:
    """A connection that gives the bytes of `whole` in pieces of the sizes given, then ends: closed, reset, or
    left open and quiet, as `end` says. For the check of Answers, which needs no socket."""

    def __init__(self, whole, sizes, end="closed"):
        self.left = whole
        self.sizes = list(sizes)
        self.end = end

    def recv(self, _):
        if not self.left and self.end == "reset":
            raise ConnectionResetError()
        if not self.left and self.end == "open":
            raise socket.timeout()
        size = self.sizes.pop(0) if self.sizes else len(self.left)
        given, self.left = self.left[:size], self.left[size:]
        return given

    def settimeout(self, _):
        pass


def selftest():
    """Checks that Answers gives the same answers however the bytes arrive. Returns the number of faults."""
    parts = [
        b"HTTP/1.1 200 OK\r\nDate: now\r\nContent-Length: 5\r\n\r\nfirst",
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 204 No Content\r\nDostoevsky-Time: 1\r\n\r\n",
        b"HTTP/1.1 100 Continue\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;x=y\r\n0\r\n\r\r\n1\r\nz\r\n0\r\nTrailer: t\r\n\r\n",
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 4\r\n\r\nHTTP",
        b"HTTP/1.0 200 OK\r\n\r\nto the end, HTTP/1.1 200 OK\r\n\r\n and all",
    ]
    whole = b"".join(parts)
    wanted = [SCRUBBED.sub(lambda m: m.group(1) + b": <time>", part) for part in parts] + ["closed", "closed"]
    faults = 0

    def check(what, sizes, stream=whole, expected=wanted, count=len(parts) + 1, end="closed"):
        nonlocal faults
        answers = Answers(Pieces(stream, sizes, end))
        got = [answers.one() for _ in range(count)] + [answers.ended()]
        if got != expected:
            faults += 1
            print("gateway_compare selftest: %s: %r, not %r" % (what, got, expected))

    check("all at once", [])
    for size in (1, 2, 3, 7, 64):
        check("pieces of %d" % size, [size] * (len(whole) // size + 1))
    for cut in range(1, len(whole)):
        check("cut at %d" % cut, [cut])
    # A connection that ends inside an answer, chunks that are none, and bytes that no answer asked for; each with
    # a connection that is closed after it, one that is reset, and one that stays open.
    bad_size = parts[4].replace(b"4;x", b"g;x")
    bad_end = parts[4].replace(b"1\r\nz\r\n", b"1\r\nzz\r\n")
    for end in ("closed", "reset", "open"):
        cut = {"closed": b"<cut>", "reset": b"<reset>"}.get(end)
        for name, stream, count, expected in [
            ("cut in a head", b"HTTP/1.1 200 OK\r\nConte", 1, [b"HTTP/1.1 200 OK\r\nConte", end]),
            ("cut in a body", parts[0][:-2], 1, [parts[0][:-2].replace(b"now", b"<time>"), end]),
            ("cut in chunks", parts[4][:-9], 1, [parts[4][:-9], end]),
            ("a chunk size that is none", bad_size + b"after", 1, [bad_size + b"after<a chunk size that is none>", end]),
            ("a chunk without its end", bad_end + b"after", 1, [bad_end + b"after<a chunk that does not end with its line>", end]),
            ("one answer asked of two", parts[1] + parts[1], 1, [parts[1], "more bytes"]),
            ("nothing at all", b"", 1, [end, end]),
        ]:
            if name.startswith("cut in"):
                if cut is None:
                    # A connection that stays open in the middle of an answer is waited on, by a socket's own time.
                    continue
                expected = [expected[0] + cut, end]
            if name == "nothing at all" and end == "open":
                continue
            for sizes in ([], [1] * len(stream), [len(stream) // 2]):
                check("%s, then %s" % (name, end), list(sizes), stream, expected, count, end)
    # An answer that only asks for the body is followed by the answer the request is for.
    for sizes in ([], [1] * len(whole), [len(parts[3]) + 3]):
        answers = Answers(Pieces(parts[3] + parts[4] + parts[1], sizes))
        got = [answers.final(), answers.final(), answers.ended()]
        if got != [[wanted[3], wanted[4]], [wanted[1]], "closed"]:
            faults += 1
            print("gateway_compare selftest: an answer that asks for the body: %r" % (got,))
    return faults


def perform(gateway, steps):
    """Runs a case's steps and returns what the gateway answered.

    A step is the bytes of a request, sent on a connection of its own, whose answer and whose end are noted; or a
    list of such bytes, sent on one connection one after the other, each answer noted before the next is sent; or
    ("head", bytes) for a request whose answer has no body whatever its headers say; or ("raw", bytes) for bytes
    after which only one answer and the end are noted.
    """
    said = []
    for step in steps:
        kind, sent = ("one", step) if isinstance(step, (bytes, list)) else step
        c = gateway.connect()
        answers = Answers(c)
        try:
            for part in sent if isinstance(sent, list) else [sent]:
                try:
                    c.sendall(part)
                except (ConnectionResetError, BrokenPipeError, ssl.SSLError):
                    # The server answered and closed before it had everything: the answer is what counts.
                    pass
                except OSError as e:
                    # What macOS says of the same thing.
                    if e.errno != errno.EPROTOTYPE:
                        raise
                said.extend(answers.final(head_only=kind == "head"))
            said.append(answers.ended())
        finally:
            c.close()
    return said


def cases():
    """Name, arguments, the steps, and the steps that read back what the case left."""
    out = []

    def case(name, steps, back=(), extra=()):
        out.append((name, tuple(extra), steps, list(back)))

    def get(path, **more):
        return request(b"GET", V1 + path, **more)

    def post(path, body=b"", **more):
        return request(b"POST", V1 + path, body, **more)

    read = b"read?topic=jobs&partition=0&offset="
    group = b"topic=jobs&partition=0&group=worker"
    publish = b"publish?topic=jobs&id=x&key=%2B%2F%CE%BB"
    back = [get(read + b"0"), get(read + b"1"), get(b"position?" + group)]

    # Go's TestProtocol, over a connection.
    protocol = [
        post(b"publish?topic=jobs", auth=b"wrong"), post(b"publish?topic=jobs&id=%xx"),
        post(b"publish?topic=jobs&topic=other"), post(publish), post(publish), post(publish, b"different"),
        get(read + b"0"), get(read + b"9007199254740993"), get(read + b"1&wait_ms=10"), get(read + b"-1"),
        get(read + b"1&wait_ms=30001"), post(b"commit?" + group + b"&expected=0", b"\x00\xff"),
        post(b"commit?" + group + b"&expected=0"), get(b"position?" + group), post(b"publish?topic=jobs", b"second"),
        get(read + b"1"),
    ]
    case("the protocol", protocol, back)
    case("the protocol, two partitions",
         protocol + [post(b"publish?topic=jobs&key=a", b"a"), post(b"publish?topic=jobs&key=b", b"b"),
                     post(b"publish?topic=jobs&key=c", b"c"), get(b"read?topic=jobs&partition=1&offset=0"),
                     get(b"read?topic=jobs&partition=2&offset=0")],
         back + [get(b"read?topic=jobs&partition=1&offset=0"), get(b"read?topic=jobs&partition=1&offset=1")],
         extra=["-partitions", "2"])

    case("the protocol over TLS", protocol, back, extra=["+tls"])
    case("the protocol over TLS 1.3 and no other", protocol, back, extra=["+tls13"])
    case("the protocol over TLS 1.2 and no other", protocol, back, extra=["+tls12"])
    case("the protocol over TLS 1.2, with an RSA key", protocol, back, extra=["+tls12-rsa"])

    case("authorization", [
        post(b"publish?topic=jobs", auth=None), post(b"publish?topic=jobs", auth=b""), post(b"publish?topic=jobs", auth=TOKEN + b"x"),
        post(b"publish?topic=jobs", auth=TOKEN[:-1]), post(b"publish?topic=jobs", auth=None, headers=[b"Authorization: bearer " + TOKEN]),
        post(b"publish?topic=jobs", auth=None, headers=[b"Authorization: Basic " + TOKEN]),
        post(b"publish?topic=jobs", auth=None, headers=[b"authorization: Bearer " + TOKEN]),
        get(b"nothing", auth=None), get(b"nothing"),
    ], [get(read + b"0"), get(read + b"1")])

    case("the router", [
        get(b"publish?topic=jobs"), post(b"read?topic=jobs&partition=0&offset=0"), request(b"PUT", V1 + b"publish?topic=jobs", b""),
        request(b"DELETE", V1 + b"commit"), ("head", request(b"HEAD", V1 + read + b"0")),
        ("head", request(b"HEAD", V1 + b"publish?topic=jobs")), request(b"OPTIONS", V1 + b"read"),
        request(b"OPTIONS", b"*"), request(b"OPTIONS", b"*", version=b"HTTP/1.0"), request(b"GET", b"*"),
        request(b"GET", b"*", version=b"HTTP/1.0"), request(b"GET", b"*", close=False), get(b"read/"), get(b"read/x"), request(b"GET", b"/"), request(b"GET", b"/dostoevsky/client/v1"),
        request(b"GET", b"/dostoevsky/client/v1/"), request(b"GET", b"/dostoevsky//client/v1/read?topic=jobs&partition=0&offset=0"),
        request(b"GET", b"/dostoevsky/client/v1/../v1/read?topic=jobs"), request(b"GET", b"/dostoevsky/client/v1/./read"),
        request(b"POST", b"/dostoevsky/client//v1/publish?topic=jobs", b"v"), request(b"GET", b"/dostoevsky/client/v1/re%61d?topic=jobs&partition=0&offset=0"),
        request(b"GET", b"/dostoevsky/client/v1/read%2F"), request(b"GET", b"/a%20b/../c d"),
    ])

    case("queries", [
        post(b"publish"), post(b"publish?topic="), post(b"publish?topic=no%20topic"), post(b"publish?topic=jobs&other=1"),
        post(b"publish?topic=jobs;id=x"), post(b"publish?topic=jobs&id=a&id=b"), post(b"publish?topic=jobs&key=%ff", b"v"),
        post(b"publish?topic=jobs&key=a+b", b"v"), post(b"publish?topic=jobs&id=" + b"i" * 257, b"v"),
        post(b"publish?topic=jobs&key=" + b"k" * 4097, b"v"), post(b"publish?topic=jobs&&id=", b"v"),
        get(b"read?topic=jobs"), get(b"read?topic=jobs&partition=0"), get(b"read?topic=jobs&partition=x&offset=0"),
        get(b"read?topic=jobs&partition=9&offset=0"), get(b"read?topic=jobs&partition=0&offset=+1"),
        get(b"read?topic=jobs&partition=0&offset=0x1"), get(b"read?topic=jobs&partition=0&offset=18446744073709551616"),
        get(b"read?topic=jobs&partition=0&offset=0&wait_ms=-1"), get(b"read?topic=jobs&partition=0&offset=0&wait_ms=x"),
        get(b"read?topic=jobs&partition=65536&offset=0"), get(b"position?topic=jobs&partition=0"),
        get(b"position?topic=jobs&partition=0&group=bad%20group"), post(b"commit?" + group), post(b"commit?" + group + b"&expected=5"),
        post(b"commit?" + group + b"&expected=-1"), post(b"commit?" + group + b"&expected=9223372036854775807"),
        post(b"commit?" + group + b"&expected=0", b"s" * 4097),
    ], [get(read + b"0"), get(read + b"1"), get(read + b"2"), get(read + b"3"), get(b"position?" + group)])

    chunked = request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: chunked"])
    case("bodies", [
        post(b"publish?topic=jobs", b"x" * MAX_VALUE), post(b"publish?topic=jobs", b"x" * (MAX_VALUE + 1)),
        request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: chunked"]) + b"5\r\nhello\r\n3\r\n, c\r\n0\r\n\r\n",
        request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: chunked"]) + b"5;x=y\r\nhello\r\n0\r\nTrailer: t\r\n\r\n",
        request(b"POST", V1 + b"publish?topic=jobs", None), post(b"publish?topic=jobs", b"body", headers=[b"Expect: 100-continue"]),
        get(read + b"0", body=b"a body on a read"),
        # Spaces and tabs after a chunk's size, and a line of 4096 bytes with its end.
        chunked + b"6 \t\r\nspaces\r\n0\r\n\r\n", chunked + b"4;" + b"x" * 4092 + b"\r\nlong\r\n0\r\n\r\n",
        # Trailers are read as headers are: an empty line that ends with a line feed alone ends the body, when a
        # request that ends as it must follows it.
        [request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: chunked"], close=False)
         + b"4\r\nbare\r\n0\r\n\n" + get(read + b"0"), b""],
    ], [get(read + b"%d" % n) for n in range(9)])

    alive = dict(close=False)
    case("one connection, several requests", [
        [post(b"publish?topic=jobs", b"one", **alive), get(read + b"0", **alive), get(b"nothing", **alive),
         post(b"publish?topic=jobs", auth=b"wrong", **alive), get(read + b"0")],
        [post(b"publish?topic=jobs", b"two", **alive) + get(read + b"1", **alive), b"", get(read + b"1", version=b"HTTP/1.0", **alive)],
        [request(b"GET", V1 + read + b"0", version=b"HTTP/1.0", headers=[b"Connection: keep-alive"], close=False), get(read + b"0")],
    ], [get(read + b"0"), get(read + b"1"), get(read + b"2")])

    for name, sent in [
        ("no request line", b"\r\n\r\n"), ("not HTTP", b"DSTV\x01\x00\x00\x00\x20\x00" + TOKEN + b"\r\n\r\n"),
        ("a version that is none", request(b"GET", V1 + b"read", version=b"HTTP/3.0")),
        ("HTTP/2's preface", b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"), ("version 0.9", b"GET /\r\n\r\n"),
        ("no host", b"GET " + V1 + b"read HTTP/1.1\r\n\r\n"), ("two hosts", request(b"GET", V1 + b"read", headers=[b"Host: other"])),
        ("a header with no colon", request(b"GET", V1 + b"read", headers=[b"nothing here"])),
        ("a space in a header's name", request(b"GET", V1 + b"read", headers=[b"A B: c"])),
        ("a byte in a header's name that no name holds", request(b"GET", V1 + b"read", headers=[b"A(B: c"])),
        ("a header with no name", request(b"GET", V1 + b"read", headers=[b": c"])),
        ("a control byte in a header's value", request(b"GET", V1 + b"read", headers=[b"A: b\x01c"])),
        ("a host that is none", b"GET " + V1 + b"read HTTP/1.1\r\nHost: a b\r\n\r\n"),
        ("no host and a space in a header's name", b"GET " + V1 + b"read HTTP/1.1\r\nA B: c\r\n\r\n"),
        ("a host that is none and a space in a header's name", b"GET " + V1 + b"read HTTP/1.1\r\nHost: a b\r\nA B: c\r\n\r\n"),
        ("a version that is none and no host", b"GET " + V1 + b"read HTTP/3.0\r\n\r\n"),
        ("a version that is none and a space in a header's name", request(b"GET", V1 + b"read", version=b"HTTP/3.0", headers=[b"A B: c"])),
        ("a version that is none and a header with no colon", request(b"GET", V1 + b"read", version=b"HTTP/3.0", headers=[b"nothing here"])),
        ("a version that is none and two hosts", request(b"GET", V1 + b"read", version=b"HTTP/3.0", headers=[b"Host: other"])),
        ("a version that is none and an encoding that is not known", request(b"POST", V1 + b"publish?topic=jobs", None, version=b"HTTP/3.0", headers=[b"Transfer-Encoding: gzip"])),
        ("version 1.2", request(b"GET", V1 + b"read?topic=jobs&partition=0&offset=0", version=b"HTTP/1.2")),
        ("an expectation that is not known and no body", request(b"GET", V1 + b"read", headers=[b"Expect: nothing"])),
        ("an expectation that is empty", request(b"POST", V1 + b"publish?topic=jobs", b"v", headers=[b"Expect:"])),
        ("a header continued", request(b"GET", V1 + b"read", headers=[b"A: b", b" c"])),
        ("two lengths", request(b"POST", V1 + b"publish?topic=jobs", b"v", headers=[b"Content-Length: 2"])),
        ("a length that is no number", request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Content-Length: x"])),
        ("a negative length", request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Content-Length: -1"])),
        ("a length and chunks", request(b"POST", V1 + b"publish?topic=jobs", b"", headers=[b"Transfer-Encoding: chunked"]) + b"0\r\n\r\n"),
        ("an encoding that is not known", request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: gzip"])),
        ("a chunk size that is none", request(b"POST", V1 + b"publish?topic=jobs", None, headers=[b"Transfer-Encoding: chunked"]) + b"zz\r\n"),
        # The lines of chunks end with a carriage return and a line feed and nothing else, as in Go 1.27.0. Each
        # of these ends where the fault is, so that nothing is left unread when the server answers.
        ("a chunk size's line that ends with a line feed alone", chunked + b"1\n"),
        ("the last chunk's line that ends with a line feed alone", chunked + b"1\r\nA\r\n0\n"),
        ("a carriage return inside a chunk size's line", chunked + b"1;a\rb\r\n"),
        ("two carriage returns at the end of a chunk size's line", chunked + b"1\r\r\n"),
        ("a chunk that ends with a line feed alone", chunked + b"1\r\nA\n0"),
        ("a chunk that ends with a carriage return alone", chunked + b"1\r\nA\r0"),
        ("a space before a chunk's size", chunked + b" 1\r\n"),
        ("a space between a chunk's size and its extension", chunked + b"1 ;x\r\n"),
        ("a trailer that is no header", chunked + b"0\r\nnothing here\r\n\r\n"),
        ("a trailer that begins with a space", chunked + b"0\r\n T: t\r\n\r\n"),
        ("chunks whose lines cost too much", (chunked + (b"1;" + b"x" * 2014 + b"\r\nA\r\n") * 9)[:-3]),
        ("a head that is too long", request(b"GET", V1 + b"read", headers=[b"X-Long: " + b"x" * (1 << 20)] * 2)),
        ("a target that is no path", request(b"GET", b"read")), ("an escape that is none", request(b"GET", b"/%zz")),
        ("an absolute target", request(b"GET", b"http://gateway" + V1 + read + b"0")),
        ("a method that is no token", request(b"G(T", V1 + b"read")), ("CONNECT", request(b"CONNECT", b"gateway:80")),
        ("an expectation that is not known", request(b"POST", V1 + b"publish?topic=jobs", b"v", headers=[b"Expect: nothing"])),
        ("a body shorter than its length", request(b"POST", V1 + b"publish?topic=jobs", b"")[:-4] .replace(b"Content-Length: 0", b"Content-Length: 9") + b"\r\n\r\nshort"),
    ]:
        case("a request that is not one: " + name, [("raw", sent)])

    case("a read that waits is answered when its time is over",
         [post(b"publish?topic=jobs", b"v"), get(read + b"1&wait_ms=300"), get(read + b"0&wait_ms=30000")])
    return out


def run_case(writer, reader, extra, steps, back):
    """What `writer`'s gateway answers to the case, and what `reader`'s then reads from the same directory."""
    root = tempfile.mkdtemp(prefix="dgc", dir="/tmp")
    try:
        with Gateway(writer, root, extra) as first:
            said = perform(first, steps)
            said.extend(first.noted())
            said.append("exit %s" % first.stop())
        if back:
            with Gateway(reader, root, extra) as second:
                said.append("read back:")
                said.extend(perform(second, back))
                said.extend(second.noted())
                said.append("exit %s" % second.stop())
        return said
    finally:
        shutil.rmtree(root, ignore_errors=True)


REFUSED = [
    ("a certificate without a key", ["-tls-cert", "c"], True),
    ("a key without a certificate", ["-tls-key=k"], True),
    ("no token", [], False),
    ("a short token", [], "short"),
    ("an address with no port", ["-listen", "nowhere"], True),
    ("an address with too many colons", ["-listen", "::1:80"], True),
    ("every address", ["-listen", ":0"], True),
    ("an address that is not this machine's", ["-listen", "0.0.0.0:0"], True),
    ("a name that is not localhost", ["-listen", "example.com:80"], True),
    ("a cap below zero", ["-max-journal-mib", "-1", "-data", "DIR/store"], True),
    ("a cap too large", ["-max-journal-mib", "1099511627777", "-data", "DIR/store"], True),
    ("a cap that is no number", ["-max-journal-mib", "x"], True),
    ("partitions that are no number", ["-partitions", "x"], True),
    ("no partitions", ["-partitions", "0", "-data", "DIR/store"], True),
    ("a flag that is not there", ["-nothing"], True),
    ("a flag with no value", ["-data"], True),
    ("help", ["-h"], True),
]


def token_made(binary):
    """What -gen-token gives, as its shape: the token itself differs every time."""
    done = subprocess.run([binary, "-gen-token"], env={"PATH": os.environ.get("PATH", "")}, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, timeout=60)
    shape = bool(re.fullmatch(rb"[A-Za-z0-9_-]{43}\n", done.stdout))
    return ["exit %d" % done.returncode, "a token of 43 characters" if shape else done.stdout, done.stderr]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--go")
    parser.add_argument("--rust")
    parser.add_argument("--selftest", action="store_true",
                        help="check the reading of answers against bytes split in every way, with no gateway")
    args = parser.parse_args()
    if args.selftest:
        faults = selftest()
        print("gateway_compare selftest: %d faults" % faults)
        return 1 if faults else 0
    if not args.go or not args.rust:
        parser.error("--go and --rust are required")
    faults = selftest()
    if faults:
        print("gateway_compare: the reading of answers is at fault; nothing was compared")
        return 2
    engines = {"go": os.path.abspath(args.go), "rust": os.path.abspath(args.rust)}
    different = 0
    try:
        for name, extra, steps, back in cases():
            got = {e: run_case(engines[e], engines["rust" if e == "go" else "go"], extra, steps, back) for e in engines}
            different += sc.report(name, got)
        for name, arguments, token in REFUSED:
            different += sc.report("refused: " + name, {e: sc.refused(engines[e], arguments, token) for e in engines}, listened=False)
        different += sc.report("a token is made", {e: token_made(engines[e]) for e in engines}, listened=False)
        tokens = {subprocess.run([engines[e], "-gen-token"], stdout=subprocess.PIPE, timeout=60).stdout for e in engines}
        if len(tokens) != 2:
            print("DIFFERENT  two tokens were the same")
            different += 1
    except (sc.CannotCompare, OSError, subprocess.TimeoutExpired) as e:
        print("gateway_compare: the comparison could not be made: %s" % e)
        return 2
    total = len(cases()) + len(REFUSED) + 1
    print("gateway_compare: %d cases, %d different or failed" % (total, different))
    return 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
