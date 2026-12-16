#!/usr/bin/env python3
"""Runs the server of each engine, sends both the same bytes, and compares what they answer.

  server_compare.py --go BIN --rust BIN

For every case each engine's dostoevsky-server is started on a new directory and a unix socket of its own, is sent the
case's bytes over one or more connections, and is ended with SIGTERM. Then the OTHER engine's server is started on the
directory the first one wrote, and everything the case published and committed is read back through it. What must be
equal between the engines: every reply, byte for byte, the points at which a connection is closed by the server, the
exit status of the server, and what is read back. One thing is made equal before comparing, because it differs from
run to run in one engine too: the time of a record in a READ_OK, which is the clock's when it was published.

The second part runs each server with arguments it refuses, and compares the exit status, standard output and standard
error, after the time of day that begins a line of Go's log is taken out.

A case whose arguments begin with +tls is run with a certificate: one for localhost that signs itself is made with
the openssl command, each server is started with it, and the client trusts it alone. +tls12 and +tls13 hold the
client to that version from below and from above, and rsa in the name makes the key an RSA key where it is
otherwise a P-256 key; short in the name makes it a P-256 key whose private scalar begins with a zero byte and is
written in 31 bytes, as the openssl command of macOS writes about one key in 256. The version each connection agreed on is among what a case's servers are compared by, and
is printed with the case.

Replies to requests that the server works on at the same time (reads and positions) may come in any order: where a
case reads several replies at once, they are put in the order of their request IDs before they are compared.
Every server that a case starts and that listens must end with status 0 when it is told to, the one that takes the
case's bytes and the one that reads back alike. Any other end fails the case, also when both engines' servers end
the same way: one that had to be killed, one a signal ended, one that ended with a status above 0. A server that is
expected to refuse to start is not among them: those are the second part, on its own path. Exit status: 0 every case is the same in both engines, 1 a case differs or failed, 2 the comparison
could not be made.
"""
import argparse
import os
import re
import select
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time

TOKEN = b"0123456789abcdef0123456789abcdef"
PUBLISH, READ, POSITION, COMMIT, PING = 1, 2, 3, 4, 5
READ_OK = 0x82
MAX_VALUE = 1 << 20


class CannotCompare(Exception):
    pass


class NotStarted(Exception):
    """A server that did not print the line it prints when it listens."""


def frame(kind, request_id, body=b"", flags=0):
    return struct.pack("<IBBI", len(body), kind, flags, request_id) + body


def str8(s):
    return bytes([len(s)]) + s


def str16(s):
    return struct.pack("<H", len(s)) + s


def publish(request_id, topic, value, message_id=b"", key=b""):
    return frame(PUBLISH, request_id, str8(topic) + str16(key) + str16(message_id) + value)


def read(request_id, topic, offset, wait_ms=0, partition=0):
    return frame(READ, request_id, str8(topic) + struct.pack("<HQH", partition, offset, wait_ms))


def position(request_id, topic, group, partition=0):
    return frame(POSITION, request_id, str8(topic) + struct.pack("<H", partition) + str8(group))


def commit(request_id, topic, group, offset, state=b"", partition=0):
    return frame(COMMIT, request_id, str8(topic) + struct.pack("<H", partition) + str8(group) + struct.pack("<Q", offset) + state)


def hello(version=1, token=TOKEN):
    return b"DSTV" + struct.pack("<HHH", version, 0, len(token)) + token


START_SECONDS = 30
START_BYTES = 4096
STOP_SECONDS = 30


SHORT_TRIES = 4096


def short_scalar_forms(der):
    """The two files of a P-256 key whose scalar begins with a zero byte, from the DER of a SEC1 key that openssl
    wrote: the key with the scalar at 32 bytes (for the certificate) and with it at 31 (for the servers). None for
    a key whose scalar does not begin with zero. OpenSSL writes the scalar at 32 bytes; LibreSSL, the openssl command
    of macOS, leaves the leading zero out and writes 31. A key that is not SEC1 of this shape, or whose lengths are
    not those of its bytes, is refused."""
    # SEQUENCE (one-byte length) { INTEGER 1, OCTET STRING (the scalar), ... }
    if (len(der) < 8 or der[0] != 0x30 or der[1] >= 0x80 or len(der) != 2 + der[1]
            or der[2:6] != bytes([0x02, 0x01, 0x01, 0x04]) or der[6] > 0x20 or len(der) < 7 + der[6]):
        raise CannotCompare("the key is not written as a P-256 SEC1 key: %r" % der[:8])
    size = der[6]
    if size == 0x1F:
        scalar = der[7:38]
    elif size == 0x20 and der[7] == 0:
        scalar = der[8:39]
    else:
        return None
    rest = der[7 + size:]
    parts = []
    for at in (0x20, 0x1F):
        inner = bytes([0x02, 0x01, 0x01, 0x04, at]) + (b"\0" if at == 0x20 else b"") + scalar + rest
        if len(inner) >= 0x80:
            raise CannotCompare("the key is longer than this case reads: %d bytes" % len(inner))
        parts.append(bytes([0x30, len(inner)]) + inner)
    return parts[0], parts[1]


def short_scalar_key(full, short):
    """Writes two files: a P-256 key whose private scalar begins with a zero byte (found by making keys until one
    does, about one in 256), at 32 bytes, and the same key with that byte left out, so that the scalar is 31 bytes
    long, as the openssl command of macOS writes it. Whichever way the openssl command writes such a key, with the
    zero or without, both files are made here from the scalar. The certificate is made from the first; the server
    is given the second."""
    import base64
    for _ in range(SHORT_TRIES):
        try:
            made = subprocess.run(
                ["openssl", "ecparam", "-name", "prime256v1", "-param_enc", "named_curve", "-genkey", "-noout"],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60)
        except (OSError, subprocess.TimeoutExpired) as e:
            raise CannotCompare("no key could be made: %s" % e)
        if made.returncode != 0:
            raise CannotCompare("no key could be made: %r" % made.stderr)
        lines = made.stdout.decode().strip().splitlines()
        if len(lines) < 3 or lines[0] != "-----BEGIN EC PRIVATE KEY-----" or lines[-1] != "-----END EC PRIVATE KEY-----":
            raise CannotCompare("the key is not written as an EC PRIVATE KEY: %r" % made.stdout[:60])
        der = base64.b64decode("".join(lines[1:-1]))
        forms = short_scalar_forms(der)
        if forms is None:
            continue
        der, cut = forms
        for path, body in ((full, der), (short, cut)):
            b64 = base64.b64encode(body).decode()
            with open(path, "w") as f:
                f.write("-----BEGIN EC PRIVATE KEY-----\n" + "\n".join(b64[i:i + 64] for i in range(0, len(b64), 64))
                        + "\n-----END EC PRIVATE KEY-----\n")
        return
    raise CannotCompare("no P-256 key with a leading zero byte in %d tries" % SHORT_TRIES)


def pair_for(root, kind):
    """A certificate for localhost that signs itself, and its key, made once for a case: the two files' names.

    It is made as contracts/v1/server/run.py makes its own: the extensions come from a file, since not every
    openssl command takes them as arguments, and the curve is written by its name, since Go refuses a certificate
    whose curve is written out in full, which is what LibreSSL writes when it is not told."""
    cert, key = os.path.join(root, kind + "-cert.pem"), os.path.join(root, kind + "-key.pem")
    if not os.path.exists(cert):
        config = os.path.join(root, kind + "-openssl.cnf")
        with open(config, "w") as f:
            f.write("[req]\ndistinguished_name=d\nx509_extensions=x\nprompt=no\n[d]\nCN=localhost\n"
                    "[x]\nsubjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:TRUE\n"
                    "keyUsage=critical,digitalSignature,keyCertSign\nextendedKeyUsage=serverAuth\n")
        new = (["-newkey", "rsa:2048"] if kind == "rsa" else
               ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-pkeyopt", "ec_param_enc:named_curve"])
        if kind == "short":
            full = os.path.join(root, kind + "-full-key.pem")
            short_scalar_key(full, key)
            new = ["-key", full]
        try:
            made = subprocess.run(
                ["openssl", "req", "-x509", *new, "-nodes", "-days", "2", "-config", config, *([] if kind == "short" else ["-keyout", key]), "-out", cert],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        except (OSError, subprocess.TimeoutExpired) as e:
            raise CannotCompare("no certificate could be made: %s" % e)
        if made.returncode != 0:
            raise CannotCompare("no certificate could be made: %r" % made.stderr)
    return cert, key


class Server:
    """One engine's server on a directory, on a unix socket beside it.

    It is a context manager: leaving the block stops the process and waits for it, whatever ended the block, so
    that no server outlives its case and the directory is removed only after its server has gone.
    """

    def __init__(self, binary, root, extra=()):
        self.process = None
        try:
            self.start(binary, root, extra)
        except BaseException as e:
            # Whatever went wrong once the process was made, the process does not outlive it: a line that is not
            # the one a server prints, a read that failed, an interrupt.
            said = self.end()
            if isinstance(e, NotStarted):
                raise CannotCompare("%s did not start: %s %r" % (binary, e, said))
            if isinstance(e, Exception) and not isinstance(e, CannotCompare):
                raise CannotCompare("%s did not start: %s: %s %r" % (binary, type(e).__name__, e, said))
            raise

    def start(self, binary, root, extra):
        """Starts the process and reads where it listens. Whatever this raises, the caller ends the process."""
        self.path = os.path.join(root, "run", "s")
        self.process = subprocess.Popen(
            [binary, "-unix", self.path, "-data", os.path.join(root, "store"), *self.arguments(root, extra)],
            env={"DOSTOEVSKY_TOKEN": TOKEN.decode(), "PATH": os.environ.get("PATH", "")},
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        line = self.first_line()
        if not (line.startswith(b"listening ") and line.endswith(self.says())):
            raise NotStarted(repr(line))
        # The socket is bound at the resolved path, which the server prints.
        self.path = line[len(b"listening "):line.rindex(b" (tls=")].decode()

    def arguments(self, root, extra):
        """The arguments of the command for a case's arguments: one that begins with +tls is not the command's, and
        stands for a certificate and its key."""
        self.tls = "".join(a for a in extra if a.startswith("+tls"))
        self.negotiated = []
        real = [a for a in extra if not a.startswith("+tls")]
        if self.tls:
            self.trusted, key = pair_for(root, "rsa" if "rsa" in self.tls else "short" if "short" in self.tls else "ec")
            real += ["-tls-cert", self.trusted, "-tls-key", key]
        return real

    def says(self):
        """How the line a server prints when it listens ends."""
        return b" (tls=true)\n" if self.tls else b" (tls=false)\n"

    def secure(self, c):
        """The connection, or a session over it when the case has a certificate. A connection that ends without
        its session being closed is an error to the client, and is noted where it happens."""
        if not self.tls:
            return c
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(self.trusted)
        for tag, version in (("12", ssl.TLSVersion.TLSv1_2), ("13", ssl.TLSVersion.TLSv1_3)):
            if tag in self.tls:
                if version == ssl.TLSVersion.TLSv1_3 and not ssl.HAS_TLSv1_3:
                    raise CannotCompare("this Python has no TLS 1.3")
                # Both bounds: the session is this version or there is none.
                context.minimum_version = context.maximum_version = version
        session = context.wrap_socket(c, server_hostname="localhost", suppress_ragged_eofs=False)
        self.negotiated.append(session.version())
        return session

    def noted(self):
        """What the sessions of this server's connections agreed on, for the comparison: each version and how many
        connections had it. Nothing without a certificate."""
        return ["negotiated %s on %d connections" % (v, self.negotiated.count(v)) for v in sorted(set(self.negotiated))]

    def first_line(self):
        """The first line of standard output, or what came of it within the time and the size a server has for it.
        The time is kept however the output arrives, a byte at a time with no end of line too."""
        line, out = b"", self.process.stdout.fileno()
        end = time.monotonic() + START_SECONDS
        while not line.endswith(b"\n") and len(line) < START_BYTES:
            left = end - time.monotonic()
            if left <= 0:
                break
            ready, _, _ = select.select([out], [], [], left)
            more = os.read(out, START_BYTES - len(line)) if ready else b""
            if not more:
                break
            line += more
        return line

    def end(self):
        """Kills the process if it still runs, and waits for it. Returns what it had written to standard error
        and nobody had read, up to a bound."""
        if self.process is None:
            return b""
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()
        said = b""
        try:
            # The process has gone, so this ends; a child of it that still holds the pipe is not waited for.
            os.set_blocking(self.process.stderr.fileno(), False)
            said = os.read(self.process.stderr.fileno(), START_BYTES) or b""
        except (OSError, ValueError):
            pass
        return said

    def __enter__(self):
        return self

    def __exit__(self, *raised):
        self.end()
        return False

    def connect(self):
        c = socket.socket(socket.AF_UNIX)
        c.settimeout(20)
        c.connect(self.path)
        return self.secure(c)

    def stop(self):
        """Asks the server to end and returns its exit status, or says that it had to be killed."""
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
        try:
            return self.process.wait(timeout=STOP_SECONDS)
        except subprocess.TimeoutExpired:
            self.end()
            return "did not end"


def receive(c, n):
    data = b""
    while len(data) < n:
        try:
            more = c.recv(n - len(data))
        except (ConnectionResetError, BrokenPipeError):
            more = b""
        except ssl.SSLEOFError:
            return data + b"<the session was not closed>"
        if not more:
            return None if not data else data + b"<cut>"
        data += more
    return data


def reply(c):
    """One frame, with the time of a found record taken out; "closed" when the server closed instead."""
    header = receive(c, 10)
    if header is None:
        return "closed"
    if len(header) != 10:
        return header
    body = receive(c, struct.unpack("<I", header[:4])[0]) or b""
    if header[4] == READ_OK and body[:1] == b"\x01":
        body = body[:11] + b"<time!!>" + body[19:]
    return header + body


def perform(server, steps):
    """Runs a case's steps and returns what the server answered. A step names its connection by a number."""
    conns, said = {}, []
    try:
        for step in steps:
            what, who = step[0], step[1]
            if who not in conns:
                conns[who] = server.connect()
            c = conns[who]
            if what == "send":
                try:
                    c.sendall(step[2])
                except (BrokenPipeError, ConnectionResetError, ssl.SSLError):
                    # The server had closed already. Whether a send finds that out is a matter of timing and
                    # no answer of the server's: the step that reads next says "closed" either way.
                    pass
            elif what == "welcome":
                said.append(receive(c, 17) or "closed")
            elif what == "reply":
                count = step[2] if len(step) > 2 else 1
                got = [reply(c) for _ in range(count)]
                # By request ID, a closed connection last.
                got.sort(key=lambda r: (1, 0) if isinstance(r, str) else (0, struct.unpack("<I", r[6:10])[0]))
                said.extend(got)
            elif what == "close":
                c.close()
                del conns[who]
    finally:
        for c in conns.values():
            c.close()
    return said


def dial(who):
    return [("send", who, hello()), ("welcome", who)]


def call(who, request):
    return [("send", who, request), ("reply", who)]


def cases():
    """Name, arguments, the steps, and the steps that read back what the case left."""
    out = []

    def case(name, steps, back=(), extra=()):
        out.append((name, tuple(extra), steps, list(back)))

    round_trip = (dial(0) + call(0, frame(PING, 1)) + call(0, publish(2, b"jobs", b"one")) + call(0, read(3, b"jobs", 0))
                  + call(0, position(4, b"jobs", b"g")) + call(0, commit(5, b"jobs", b"g", 0, b"state"))
                  + call(0, commit(5, b"jobs", b"g", 0, b"state")) + call(0, position(4, b"jobs", b"g"))
                  + call(0, read(6, b"jobs", 1)))
    back = dial(0) + call(0, read(1, b"jobs", 0)) + call(0, read(2, b"jobs", 1)) + call(0, position(3, b"jobs", b"g"))
    case("round trip", round_trip, back)
    case("round trip, segmented", round_trip, back, extra=["-segmented"])
    case("round trip over TLS", round_trip, back, extra=["+tls"])
    case("round trip over TLS 1.3 and no other", round_trip, back, extra=["+tls13"])
    case("round trip over TLS 1.2 and no other", round_trip, back, extra=["+tls12"])
    case("round trip over TLS 1.2, with an RSA key", round_trip, back, extra=["+tls12-rsa"])
    case("round trip over TLS, with a key whose scalar is 31 bytes", round_trip, back, extra=["+tls-short"])
    case("round trip, two partitions", round_trip + call(0, read(7, b"jobs", 0, partition=1))
         + call(0, read(8, b"jobs", 0, partition=2)),
         back + call(0, read(4, b"jobs", 0, partition=1)) + call(0, read(5, b"jobs", 0, partition=2)),
         extra=["-partitions", "2"])

    for name, version, token in [("wrong token", 1, b"wrong-token-wrong-token"), ("short token", 1, b"short"),
                                 ("version 0", 0, TOKEN), ("version 0, wrong token", 0, b"wrong-token-wrong-token"),
                                 ("newer client", 9, TOKEN), ("empty token", 1, b"")]:
        case("handshake: " + name, [("send", 0, hello(version, token)), ("welcome", 0), ("send", 0, frame(PING, 1)),
                                    ("reply", 0)])
    case("handshake: not the protocol", [("send", 0, b"GET / HTTP/1.1\r\n\r\n"), ("welcome", 0)])
    case("handshake: reserved bytes set", [("send", 0, b"DSTV\x01\x00\x01\x00\x20\x00" + TOKEN), ("welcome", 0)])

    case("request errors keep the connection",
         dial(0) + call(0, frame(POSITION, 7, b"\x03a b\x00\x00\x01g")) + call(0, read(8, b"jobs", 0))
         + call(0, read(9, b"jobs", 0, partition=5)) + call(0, frame(PING, 9))
         + call(0, publish(10, b"jobs", b"x" * (MAX_VALUE + 1))) + call(0, publish(11, b"jobs", b"v", key=b"k" * 4097))
         + call(0, publish(12, b"jobs", b"v", message_id=b"i" * 257)) + call(0, publish(13, b"jobs", b"v", key=b"\xff"))
         + call(0, publish(14, b"no topic!", b"v")) + call(0, read(15, b"jobs", 1 << 63))
         + call(0, read(16, b"jobs", 0, wait_ms=30001)) + call(0, commit(17, b"jobs", b"g", (1 << 63) - 1))
         + call(0, commit(18, b"jobs", b"bad group", 0)) + call(0, commit(19, b"jobs", b"g", 5))
         + call(0, publish(20, b"jobs", b"x" * MAX_VALUE)) + call(0, frame(PING, 21)),
         dial(0) + call(0, read(1, b"jobs", 0)) + call(0, read(2, b"jobs", 1)))

    too_long = struct.pack("<IBBI", MAX_VALUE + (8 << 10) + 1, PUBLISH, 0, 1)
    for name, sent in [("flags", frame(PING, 1, flags=1)), ("zero id", frame(PING, 0)), ("unknown type", frame(6, 1)),
                       ("type 0", frame(0, 1)), ("reply type", frame(0x85, 1)), ("bytes left", frame(PING, 1, b"\x00")),
                       ("overrun", frame(POSITION, 1, b"\x09a")), ("too long", too_long),
                       ("unanswered id", read(1, b"jobs", 0, wait_ms=30000) + frame(PING, 1))]:
        case("connection error: " + name, dial(0) + [("send", 0, sent), ("reply", 0), ("reply", 0)])

    pipelined = b"".join(publish(2 * i + 1, b"jobs", b"v%d" % i) + commit(2 * i + 2, b"jobs", b"g", i) for i in range(100))
    case("pipelined writes", dial(0) + [("send", 0, pipelined), ("reply", 0, 200)],
         dial(0) + [("send", 0, b"".join(read(i + 1, b"jobs", i) for i in range(101))), ("reply", 0, 101)]
         + call(0, position(200, b"jobs", b"g")))

    case("message ids",
         dial(0) + call(0, publish(1, b"jobs", b"first", message_id=b"x")) + call(0, publish(2, b"jobs", b"first", message_id=b"x"))
         + call(0, publish(3, b"jobs", b"different", message_id=b"x")) + call(0, publish(4, b"jobs", b"second", message_id=b"y"))
         + call(0, publish(5, b"other", b"first", message_id=b"x", key=b"key")),
         dial(0) + call(0, read(1, b"jobs", 0)) + call(0, read(2, b"jobs", 1)) + call(0, read(3, b"jobs", 2))
         + call(0, read(4, b"other", 0)))

    case("a read that waits is answered when the record comes",
         dial(0) + dial(1) + call(0, read(1, b"jobs", 0, wait_ms=50)) + [("send", 0, read(2, b"jobs", 0, wait_ms=30000))]
         + call(1, publish(1, b"jobs", b"late")) + [("reply", 0)])

    case("a client that goes with a request unanswered",
         dial(0) + [("send", 0, read(1, b"jobs", 0, wait_ms=30000)), ("close", 0)] + dial(1) + call(1, frame(PING, 1)))

    case("half a frame, then the connection goes",
         dial(0) + [("send", 0, publish(1, b"jobs", b"value")[:14]), ("close", 0)] + dial(1) + call(1, read(1, b"jobs", 0)))
    return out


def run_case(writer, reader, extra, steps, back):
    """What `writer`'s server answers to the case, and what `reader`'s server then reads from the same directory."""
    root = tempfile.mkdtemp(prefix="dsc", dir="/tmp")
    try:
        with Server(writer, root, extra) as first:
            said = perform(first, steps)
            said.extend(first.noted())
            said.append("exit %s" % first.stop())
        if back:
            # The other engine opens the directory with the arguments it was made with: they are the store's
            # configuration, and a store is refused when it is opened with another.
            with Server(reader, root, extra) as second:
                said.append("read back:")
                said.extend(perform(second, back))
                said.extend(second.noted())
                said.append("exit %s" % second.stop())
        return said
    finally:
        shutil.rmtree(root, ignore_errors=True)


STAMP = re.compile(rb"^\d{4}/\d\d/\d\d \d\d:\d\d:\d\d ", re.M)

REFUSED = [
    ("a negative cap", ["-journal-cap", "-1"], True),
    ("a negative number of read tasks", ["-read-tasks=-1"], True),
    ("a certificate without a key", ["-tls-cert", "c"], True),
    ("a key without a certificate", ["-tls-key=k"], True),
    ("no token", [], False),
    ("a short token", [], "short"),
    ("partitions that are no number", ["-partitions", "x"], True),
    ("partitions out of range", ["-partitions", "99999999999999999999"], True),
    ("a flag that is not there", ["-nothing"], True),
    ("a flag with no value", ["-data"], True),
    ("help", ["-h"], True),
    ("no partitions", ["-partitions", "0", "-data", "DIR/store"], True),
    ("a socket path with no directory of its own", ["-unix", "/", "-data", "DIR/store"], True),
    ("an address that is not this machine's", ["-listen", "0.0.0.0:0", "-data", "DIR/store"], True),
]


def refused(binary, arguments, token):
    root = tempfile.mkdtemp(prefix="dsc", dir="/tmp")
    try:
        env = {"PATH": os.environ.get("PATH", "")}
        if token:
            env["DOSTOEVSKY_TOKEN"] = token if isinstance(token, str) else TOKEN.decode()
        done = subprocess.run([binary] + [a.replace("DIR", root) for a in arguments], env=env, cwd=root,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60)
        text = STAMP.sub(b"", done.stderr).replace(root.encode(), b"DIR").replace(binary.encode(), b"PROGRAM")
        # A port the system chose differs from run to run. Go names every address `[::]` where the machine has
        # both families, and the name is compared.
        out = re.sub(rb"(0\.0\.0\.0|\[::\]):\d+", rb"\1:PORT", done.stdout.replace(root.encode(), b"DIR"))
        return ["exit %d" % done.returncode, out, text]
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--go", required=True)
    parser.add_argument("--rust", required=True)
    args = parser.parse_args()
    engines = {"go": os.path.abspath(args.go), "rust": os.path.abspath(args.rust)}
    different = 0
    try:
        for name, extra, steps, back in cases():
            got = {e: run_case(engines[e], engines["rust" if e == "go" else "go"], extra, steps, back) for e in engines}
            different += report(name, got)
        for name, arguments, token in REFUSED:
            different += report("refused: " + name, {e: refused(engines[e], arguments, token) for e in engines}, listened=False)
    except (CannotCompare, OSError, subprocess.TimeoutExpired) as e:
        print("server_compare: the comparison could not be made: %s" % e)
        return 2
    total = len(cases()) + len(REFUSED)
    print("server_compare: %d cases, %d different or failed" % (total, different))
    return 1 if different else 0


def shown(item):
    if isinstance(item, bytes) and len(item) > 96:
        return "%r... (%d bytes)" % (item[:96], len(item))
    return repr(item)


def stops_failed(said):
    """The ends of a case's servers that were not status 0: one that had to be killed, one a signal ended, one that
    ended with a status of its own. Every server here listened and was told to end, so nothing else is in order."""
    return [s for s in said if isinstance(s, str) and s.startswith("exit ") and s != "exit 0"]


def report(name, got, listened=True):
    """Prints how a case came out and returns 1 when it differs or failed. `listened` is false for the servers that
    are expected to refuse to start: their status is compared, and is not required to be 0."""
    failed = {e: stops_failed(got[e]) if listened else [] for e in got}
    if any(failed.values()):
        # Two servers that fail to stop in the same way are not the same answer: the case has failed.
        print("FAILED     %s: a server did not end with status 0: go %r, rust %r" % (name, failed["go"], failed["rust"]))
        return 1
    if got["go"] == got["rust"]:
        agreed = sorted({s for s in got["go"] if isinstance(s, str) and s.startswith("negotiated ")})
        print("same       %s (%d)%s" % (name, len(got["go"]), "".join("; " + a for a in agreed)))
        return 0
    print("DIFFERENT  %s" % name)
    for at in range(max(len(got["go"]), len(got["rust"]))):
        go = got["go"][at] if at < len(got["go"]) else "<nothing>"
        rust = got["rust"][at] if at < len(got["rust"]) else "<nothing>"
        if go != rust:
            print("  at %d\n    go:   %s\n    rust: %s" % (at, shown(go), shown(rust)))
    return 1


if __name__ == "__main__":
    sys.exit(main())
