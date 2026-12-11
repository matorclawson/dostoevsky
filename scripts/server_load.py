#!/usr/bin/env python3
"""Puts the server of each engine under the same load, at its default limits, and reports its threads and memory.

  server_load.py [--go BIN] [--rust BIN] [--connections 1024] [--publishes 16] [--waits 4] [--wait-ms 30000]
                 [--window 3] [--closes 64] [--settle 1] [--server-waits 4096] [--tls]
                 [--large-connections 64] [--large-bytes 16384] [--large-after 60] [--dir DIR]

Each engine's dostoevsky-server is started on a new directory and a unix socket of its own, with no limit set, so
every limit is the default. One engine alone may be given. The load is the same for both and has five parts:

  1. every connection is opened and greeted, and each sends its publishes in one write and reads the replies.
     Then, with all of them open, some of them (--large-connections) each send one record of --large-bytes
     bytes and after it --large-after records of 200 bytes, a write each, and only then read the replies: more
     arrives on each than the server takes at once, and over TLS more than a session keeps deciphered (16 KiB),
     so that what was deciphered and not yet read must be kept in its order;
  2. every connection sends reads of the offset after the last record, each of which waits, and a ping after them;
  3. at rest: for a window of time nothing is sent, and the processor time the server takes is what waiting costs;
  4. cancellation: connections are closed with their reads still waiting, and then nothing is sent for the settling
     time; the processor time the server takes from the first close to the end of that time is what clients that go
     cost, the others' waking included. The same time passes once more with nothing sent, and the server must take no
     more in it than at rest: otherwise the closes were not finished and the number is reported as not measured;
  5. reconnection: a new connection is made in the place of each closed one, with new waiting reads; its processor
     time is reported apart, so that the cost of part 4 holds no connecting, greeting or admitting.

Then the replies of the reads are read when their waits end.

The reads are known to hold a wait each, not supposed to. The load offers exactly as many waiting reads as the
server has waits (--server-waits, 4096 by default, which --connections times --waits must equal), and the server
refuses a waiting read with the error `limit` when every wait is taken and only then (docs/wire-v1.md, "Admission
and progress"). So one more waiting read is sent immediately before the window at rest and immediately after it,
and each must be refused with `limit`: at both moments every wait was held, and since no reply to an offered read
was there to read at either moment, by the same reads. A read that was only queued, taken from the connection and
not yet waiting, leaves a wait free, and the extra read is then not refused. The same extra read is sent after the
reconnection: every wait a close freed has been taken again.

Each server's directory, its store and its socket, is made in --dir: by default in the directory
DOSTOEVSKY_TEST_SHORT_DIR names, or in /tmp. The path must be short, since the socket's name must fit a unix
address. The file system of that directory is printed, because the seconds the publishes take depend on it: the
servers sync every publish before they answer it, and where /tmp is kept in memory a sync costs nothing. Those
seconds are then no rate of a disk. The threads, the memory and the processor time are what the load is for.

Nothing is tried again. A connection in a closed one's place that is not greeted, or one of its reads that is
refused, means that the server had not finished with the closes within the settling time; the cancellation's cost
would then run into the reconnection's, and the load is reported as not served instead.

While the load runs the server's process is looked at every 50 ms: how many threads it has and how much memory is
resident. The largest of each is reported, with the time each part took and the processor time the server used in
each part. The window must end before the first read's wait can, by this script's clock.

The script measures; it does not judge the numbers. Exit status: 0 both servers served the whole load and every
wait was shown to be held, 1 one of them did not or a wait was not, 2 the load could not be made (no socket could
be bound, too few descriptors are allowed, or the numbers asked for do not fill the server's waits exactly; the
line printed says which).
"""
import argparse
import os
import resource
import select
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server_compare as sc  # noqa: E402

PUBLISH_OK, READ_OK, PING_OK, ERROR = 0x81, 0x82, 0x85, 0xFF
LIMIT = 6
PING_ID = 9000
EXTRA_ID = 20000
EXTRA_SECONDS = 5


class NotServed(Exception):
    pass


def cpu_seconds(pid):
    """Processor time a process has used, user and system, in seconds; None when it cannot be read."""
    try:
        with open("/proc/%d/stat" % pid) as f:
            # The fields after the name, which is in brackets and may hold spaces.
            fields = f.read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    except FileNotFoundError:
        pass
    except (IndexError, ValueError, OSError):
        return None
    # No /proc: ps, whose times are [days-]hours:minutes:seconds, or minutes:seconds, with hundredths.
    try:
        total = 0.0
        for column in ("utime=", "stime="):
            text = subprocess.run(["ps", "-o", column, "-p", str(pid)], capture_output=True, text=True).stdout.strip()
            days, _, clock = text.rpartition("-")
            seconds = 0.0
            for part in clock.split(":"):
                seconds = seconds * 60 + float(part)
            total += seconds + 86400 * int(days or 0)
        return total
    except (ValueError, OSError):
        return None


def sample(pid):
    """(threads, resident kilobytes) of a process, or None when it cannot be read."""
    try:
        with open("/proc/%d/status" % pid) as f:
            fields = dict(line.split(":", 1) for line in f if ":" in line)
        return int(fields["Threads"]), int(fields["VmRSS"].split()[0])
    except FileNotFoundError:
        pass
    except (KeyError, ValueError, OSError):
        # OSError: the process ended while it was looked at.
        return None
    # No /proc: ps. One line per thread with -M where ps has it (macOS), after a heading.
    try:
        rss = int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout)
        lines = subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True).stdout.splitlines()
        return max(len(lines) - 1, 0), rss
    except (ValueError, OSError):
        return None


class Watch(threading.Thread):
    """Looks at the process every 50 ms until stopped, and keeps the largest of each number."""

    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid, self.threads, self.resident, self.looks, self.end = pid, 0, 0, 0, threading.Event()

    def run(self):
        while not self.end.is_set():
            got = sample(self.pid)
            if got is not None:
                self.threads, self.resident, self.looks = max(self.threads, got[0]), max(self.resident, got[1]), self.looks + 1
            self.end.wait(0.05)

    def stop(self):
        self.end.set()
        self.join()


def frames(c, count, kind, what):
    """Reads `count` replies and returns their bodies. Anything but `kind` is a load that was not served."""
    bodies = []
    for _ in range(count):
        header = sc.receive(c, 10)
        if header is None or len(header) != 10:
            raise NotServed("%s: the server closed the connection or cut a reply: %r" % (what, header))
        body = sc.receive(c, struct.unpack("<I", header[:4])[0]) or b""
        if header[4] != kind:
            raise NotServed("%s: reply of kind 0x%02x, want 0x%02x: %r" % (what, header[4], kind, body[:80]))
        bodies.append(body)
    return bodies


def readable(conns):
    """The connections on which something can be read now: an answer, or the end of the connection."""
    poll, by = select.poll(), {}
    for c in conns:
        poll.register(c, select.POLLIN)
        by[c.fileno()] = c
    ready = [by[fd] for fd, _ in poll.poll(0)]
    # Over TLS a session may hold bytes it has taken from its connection already, which the system no longer shows.
    return ready + [c for c in conns if c not in ready and getattr(c, "pending", lambda: 0)() > 0]


def greeted(welcome):
    """Whether what came after the HELLO is a whole WELCOME with the status that accepts."""
    return welcome is not None and len(welcome) == 17 and welcome[:4] == b"DSTV" and welcome[4] == 0


def wait_on(c, o, end, wait_ms):
    """Sends a connection's waiting reads and a ping after them."""
    c.sendall(b"".join(sc.read(1000 + i, b"load", end, wait_ms=wait_ms) for i in range(o.waits)) + sc.frame(sc.PING, PING_ID))


def taken(c, what):
    """Reads the answer to the ping: the server has taken the reads sent before it, and has answered none."""
    frames(c, 1, PING_OK, what)


def all_held(c, request_id, end, over, when):
    """Sends one more waiting read on a connection that holds its own, and requires the server's refusal of it.

    The server refuses a waiting read with `limit` only when every wait is taken, so the refusal says that all of
    them are held now. A read that is not refused within a few seconds has been given a wait: one was free."""
    c.sendall(sc.read(request_id, b"load", end, wait_ms=max(1, int((over - time.monotonic()) * 1000))))
    keep = c.gettimeout()
    c.settimeout(EXTRA_SECONDS)
    try:
        header = sc.receive(c, 10)
        if header is None or len(header) != 10:
            raise NotServed("%s: the server closed the connection or cut a reply: %r" % (when, header))
        body = sc.receive(c, struct.unpack("<I", header[:4])[0]) or b""
    except socket.timeout:
        raise NotServed("%s: one more waiting read was not refused in %d s, so not every wait was held" % (when, EXTRA_SECONDS))
    finally:
        c.settimeout(keep)
    if header[4] != ERROR or struct.unpack("<I", header[6:10])[0] != request_id or body != bytes([LIMIT]):
        raise NotServed("%s: one more waiting read was answered with kind 0x%02x %r, want the error `limit`: "
                        "not every wait was held, or a read had ended" % (when, header[4], body[:40]))


def load(binary, root, o):
    server = sc.Server(binary, root, ["+tls"] if o.tls else [])
    pid = server.process.pid
    watch = Watch(pid)
    watch.start()
    conns, took, cpu = [], {}, {}
    try:
        rest = sample(pid)
        cpu["start"] = cpu_seconds(pid)
        begun = time.monotonic()
        for _ in range(o.connections):
            c = server.connect()
            c.settimeout(o.wait_ms / 1000 + 60)
            c.sendall(sc.hello())
            if not greeted(sc.receive(c, 17)):
                raise NotServed("connection %d was not greeted" % len(conns))
            conns.append(c)
        took["connect"] = time.monotonic() - begun

        begun = time.monotonic()
        value = b"v" * o.value_bytes
        for c in conns:
            c.sendall(b"".join(sc.publish(i + 1, b"load", value) for i in range(o.publishes)))
        for c in conns:
            frames(c, o.publishes, PUBLISH_OK, "publish")
        took["publish"] = time.monotonic() - begun
        after_publish = (watch.threads, watch.resident)
        cpu["published"] = cpu_seconds(pid)

        # The large records. Every write is a record of the session's own over TLS, and none is read before all
        # are sent: the server has the first, of more than it reads at once, and the small ones behind it.
        begun = time.monotonic()
        large = conns[:o.large_connections]
        first = sc.publish(100, b"load", b"L" * o.large_bytes)
        for c in large:
            c.sendall(first)
            for i in range(o.large_after):
                c.sendall(sc.publish(101 + i, b"load", b"s" * 200))
        for c in large:
            frames(c, 1 + o.large_after, PUBLISH_OK, "publish of a large record and those after it")
        took["large"] = time.monotonic() - begun
        cpu["large"] = cpu_seconds(pid)

        begun = time.monotonic()
        end = o.connections * o.publishes + len(large) * (1 + o.large_after)
        # No wait can end before this, by this clock: the server starts a read's time when it takes the read.
        over = begun + o.wait_ms / 1000
        for c in conns:
            wait_on(c, o, end, o.wait_ms)
        for c in conns:
            taken(c, "the ping after the waiting reads")
        took["admit"] = time.monotonic() - begun

        # At rest. The settling time first, for the threads that were just given the reads to reach their sleep:
        # an extra read sent while one of them is still on its way would take that one's wait. Then every wait
        # must be held, immediately before the window and immediately after it.
        time.sleep(o.settle)
        all_held(conns[0], EXTRA_ID, end, over, "before the window at rest")
        early = set(readable(conns))
        idle_from, idle_cpu = time.monotonic(), cpu_seconds(pid)
        if idle_from + o.window + 2 * o.settle + 8 > over:
            raise NotServed("the reads were taken %.1f s after the first was sent, too late for a window of %g s and "
                            "the closes inside a wait of %d ms: give a longer --wait-ms" % (idle_from - begun, o.window, o.wait_ms))
        time.sleep(o.window)
        cpu["idle"] = (cpu_seconds(pid), idle_cpu, time.monotonic() - idle_from)
        early |= set(readable(conns))
        all_held(conns[0], EXTRA_ID + 1, end, over, "after the window at rest")
        waited = (len(conns) - len(early)) * o.waits

        # Cancellation. The connections after the first are closed, each with its reads waiting, and nothing else
        # is sent until the settling time is over. The first connection is kept: it sends the extra reads.
        closing = range(1, 1 + o.closes)
        cancel_from, cancel_cpu = time.monotonic(), cpu_seconds(pid)
        for at in closing:
            conns[at].close()
            # Out of the list at once, so that nothing is closed twice.
            conns[at] = None
        time.sleep(o.settle)
        cpu["cancel"] = (cpu_seconds(pid), cancel_cpu, time.monotonic() - cancel_from)
        # The same time once more with nothing sent. The cancellation's number is the processor time from the
        # first close to the end of the settling time; whether the server had finished by then is what this
        # second sample says: a server that still works on the closes takes more here than it takes at rest.
        tail_from, tail_cpu = time.monotonic(), cpu["cancel"][0]
        time.sleep(o.settle)
        cpu["tail"] = (cpu_seconds(pid), tail_cpu, time.monotonic() - tail_from)

        # Reconnection. A new connection in each closed one's place, with reads that end when the others do. None
        # is tried again: the server has had the settling time to free the places and the waits.
        again_from, again_cpu = time.monotonic(), cpu_seconds(pid)
        for at in closing:
            c = server.connect()
            conns[at] = c
            c.settimeout(o.wait_ms / 1000 + 60)
            c.sendall(sc.hello())
            if not greeted(sc.receive(c, 17)):
                raise NotServed("a connection in a closed one's place was not greeted %g s after the closes" % o.settle)
            wait_on(c, o, end, max(1, int((over - time.monotonic()) * 1000)))
        for at in closing:
            taken(conns[at], "the ping on a connection in a closed one's place")
        # A read that is refused is answered a moment after the ping.
        time.sleep(0.2)
        cpu["reconnect"] = (cpu_seconds(pid), again_cpu, time.monotonic() - again_from)
        answered = len(readable([conns[at] for at in closing]))
        if answered:
            raise NotServed("%d connections in closed ones' places had a read answered at once, %g s after the closes: "
                            "the waits were not yet free, or a read did not wait" % (answered, o.settle))
        all_held(conns[0], EXTRA_ID + 2, end, over, "after the reconnection")
        # The connections that were not closed must still be waiting: a close may wake them, and must not end them.
        early_after = len(set(readable(conns)) - early)

        if time.monotonic() >= over:
            raise NotServed("the closes and the reconnection ended after the first read's wait could: give a longer --wait-ms")
        for c in conns:
            for body in frames(c, o.waits, READ_OK, "waiting read"):
                if body[:1] != b"\x00":
                    raise NotServed("a waiting read found a record at the end: %r" % body[:40])
        took["wait"] = time.monotonic() - begun
        cpu["end"] = cpu_seconds(pid)
    finally:
        for c in conns:
            if c is not None:
                c.close()
        watch.stop()
        status = server.stop()
        server.end()
    if status != 0:
        raise NotServed("the server ended with status %r" % (status,))
    return {"rest": rest, "after_publish": after_publish, "peak": (watch.threads, watch.resident), "looks": watch.looks,
            "took": took, "cpu": cpu, "waited": waited, "early_after": early_after}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--go")
    parser.add_argument("--rust")
    parser.add_argument("--connections", type=int, default=1024)
    parser.add_argument("--publishes", type=int, default=16)
    parser.add_argument("--waits", type=int, default=4)
    parser.add_argument("--wait-ms", type=int, default=30000)
    parser.add_argument("--window", type=float, default=3, help="seconds at rest over which processor time is measured")
    parser.add_argument("--closes", type=int, default=64, help="connections closed, and then replaced, while the reads wait")
    parser.add_argument("--settle", type=float, default=1, help="seconds in which nothing is sent: after the reads are taken, and after the closes")
    parser.add_argument("--server-waits", type=int, default=4096, help="the server's limit of waiting reads; its default")
    parser.add_argument("--value-bytes", type=int, default=256)
    parser.add_argument("--large-connections", type=int, default=64, help="connections that send the large records; 0 for none")
    parser.add_argument("--large-bytes", type=int, default=16384, help="the first record each of them sends")
    parser.add_argument("--large-after", type=int, default=60, help="records of 200 bytes each of them sends after it, a write each")
    parser.add_argument("--dir", help="where each server's directory is made; a short path. Default: the directory "
                                      "DOSTOEVSKY_TEST_SHORT_DIR names, or /tmp")
    parser.add_argument("--tls", action="store_true",
                        help="every connection over TLS: each server is started with a certificate made for the run, "
                             "as server_compare.py makes its own (needs the openssl command)")
    o = parser.parse_args()

    if not (o.go or o.rust):
        print("cannot load: no server was given (--go, --rust)")
        return 2
    if not 0 <= o.large_connections <= o.connections or o.large_bytes < 1 or o.large_after < 0:
        print("cannot load: the large records are sent by none or some of the %d connections, and have a byte at least" % o.connections)
        return 2
    if o.connections * o.waits != o.server_waits:
        print("cannot load: %d connections with %d waiting reads each are %d, and the server has %d waits; the two "
              "must be equal for the waits to be shown held" % (o.connections, o.waits, o.connections * o.waits, o.server_waits))
        return 2
    if not 0 < o.closes < o.connections or not 0 < o.wait_ms <= 30000 or not 0 < o.waits <= 254:
        # 254: a connection may have 256 requests unanswered, and the ping and the extra read are two of them.
        print("cannot load: --closes must be above 0 and below --connections, --wait-ms at most 30000, and --waits at most 254")
        return 2
    # The script holds one descriptor for each connection, and each server one more.
    need = o.connections + 64
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    if soft < need:
        if hard != resource.RLIM_INFINITY and hard < need:
            print("cannot load: %d descriptors are needed and %d are allowed" % (need, hard))
            return 2
        resource.setrlimit(resource.RLIMIT_NOFILE, (need, hard))

    print("load: %d connections%s, each %d publishes of %d bytes, then %d reads waiting %d ms; %g s at rest, %d closes, "
          "%g s to settle" % (o.connections, " over TLS" if o.tls else "", o.publishes, o.value_bytes, o.waits, o.wait_ms,
                              o.window, o.closes, o.settle))
    # In /tmp, or in the short directory DOSTOEVSKY_TEST_SHORT_DIR names, as the socket tests of the Rust command
    # take it, when no directory is given.
    parent = o.dir or os.environ.get("DOSTOEVSKY_TEST_SHORT_DIR", "/tmp")
    kind = "not known"
    try:
        said = subprocess.run(["stat", "-f", "-c", "%T", parent], capture_output=True, text=True, timeout=10)
        if said.returncode == 0 and said.stdout.strip():
            kind = said.stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        pass
    print("stores: each server's directory is made in %s, file system %s; the seconds of the publishes are that file "
          "system's and not a disk's unless it is one" % (parent, kind))
    failed = False
    for name, binary in (("go", o.go), ("rust", o.rust)):
        if not binary:
            continue
        # A short path: the socket's name must fit a unix address.
        root = tempfile.mkdtemp(prefix="dsl", dir=parent)
        try:
            got = load(binary, root, o)
        except sc.CannotCompare as e:
            print("cannot load: %s" % e)
            return 2
        except (NotServed, OSError) as e:
            print("%-4s NOT SERVED: %s" % (name, e))
            failed = True
            continue
        finally:
            shutil.rmtree(root, ignore_errors=True)
        if got["rest"] is None or got["looks"] == 0:
            print("cannot load: the threads and memory of %s could not be read" % name)
            return 2
        print("%-4s at rest: %d threads, %d kB resident" % (name, got["rest"][0], got["rest"][1]))
        print("%-4s after the publishes: peak %d threads, %d kB resident" % (name, got["after_publish"][0], got["after_publish"][1]))
        print("%-4s whole load: peak %d threads, %d kB resident (%d looks)" % (name, got["peak"][0], got["peak"][1], got["looks"]))
        print("%-4s seconds: connect %.2f, publish %.2f, reads taken %.2f, wait %.2f" % (
            name, got["took"]["connect"], got["took"]["publish"], got["took"]["admit"], got["took"]["wait"]))
        cpu = got["cpu"]
        after, before, seconds = cpu["idle"]
        if None in (cpu["start"], cpu["published"], cpu["large"], cpu["end"], after, before, *cpu["cancel"][:2], *cpu["tail"][:2], *cpu["reconnect"][:2]):
            print("cannot load: the processor time of %s could not be read" % name)
            return 2
        print("%-4s processor seconds: connect and publish %.2f, the whole wait %.2f" % (name, cpu["published"] - cpu["start"], cpu["end"] - cpu["large"]))
        if o.large_connections:
            print("%-4s large records: %d connections each sent one record of %d bytes and then %d of 200 bytes, a write "
                  "each, and read nothing before; all %d were answered; %.2f seconds, %.2f processor seconds" % (
                      name, o.large_connections, o.large_bytes, o.large_after, o.large_connections * (1 + o.large_after),
                      got["took"]["large"], cpu["large"] - cpu["published"]))
        sent = o.connections * o.waits
        rate = (after - before) / seconds
        print("%-4s at rest: all %d waits were held before the window and after it, and %d of %d reads were seen to wait "
              "through it; %.3f processor seconds in %.2f seconds, %.1f%% of one processor" % (
                  name, o.server_waits, got["waited"], sent, after - before, seconds, 100 * rate))
        after, before, seconds = cpu["cancel"]
        print("%-4s cancellation: %d connections closed with %d reads waiting and nothing else sent; %.3f processor "
              "seconds in %.2f seconds, of which %.3f is what the same time costs at rest; %.3f ms for each close" % (
                  name, o.closes, o.closes * o.waits, after - before, seconds, rate * seconds,
                  1000 * (after - before - rate * seconds) / o.closes))
        after, before, seconds = cpu["tail"]
        # Twice what rest costs, and two ticks of the clock the processor time is counted in.
        finished = after - before <= 2 * rate * seconds + 0.02
        print("%-4s after the settling time, the same time again with nothing sent: %.3f processor seconds in %.2f "
              "seconds, where rest costs %.3f: the closes %s" % (
                  name, after - before, seconds, rate * seconds,
                  "were finished within the settling time" if finished else "were NOT finished"))
        if not finished:
            print("%-4s NOT MEASURED: the server was still at work after the settling time, so the cancellation's number "
                  "does not hold all of its cost and the reconnection's holds some of it; give a longer --settle" % name)
            failed = True
        after, before, seconds = cpu["reconnect"]
        print("%-4s reconnection: %d connections and %d reads in their places, none tried again, and all %d waits held "
              "after it; %.3f processor seconds in %.2f seconds" % (
                  name, o.closes, o.closes * o.waits, o.server_waits, after - before, seconds))
        if got["waited"] != sent or got["early_after"]:
            # The numbers above are then not of the load that was asked for, and are not to be read as if they were.
            print("%-4s NOT MEASURED: %d reads did not wait through the window, %d connections had an answer after the "
                  "closes that they did not have before" % (name, sent - got["waited"], got["early_after"]))
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
