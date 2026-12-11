#!/usr/bin/env python3
"""Measures what new TLS sessions cost the clients a Rust dostoevsky-server already has.

  server_handshakes.py --rust BIN [--before BIN] [--again] [--rounds 5] [--rates 50,200] [--producers 1,32]
                       [--counts 2048,16384] [--warm 64] [--value-bytes 512]
  server_handshakes.py --rust BIN --connect [--repeats 3] [--new 64] [--held 880] [--waits 4]
  server_handshakes.py --rust BIN [--go BIN] --idle 0,500,980 [--rounds 5] [--producers 1,32] [--counts 2048,16384]
                       [--segmented]

A server that agrees a session on the thread that also serves every connection it has gives that thread to a
client that only opens sessions, and the others wait; the Rust server did so until it was given a thread for the
agreements, and this is the measurement of that. The first two forms start the server on a new directory and a unix socket
of its own, with a certificate made for the run (as server_compare.py makes its own), every limit at its default.
Only the Rust server is run: its numbers are compared with its own.

The directory is made in /tmp, or in the one DOSTOEVSKY_TEST_SHORT_DIR names (a short path: the socket's name must
fit a unix address). Every publish is synced by the server before it is answered, so the rates are those of the
file system that directory is on, which is printed: in a /tmp that is kept in memory a sync costs nothing.

The first form. A trial starts a new server, publishes --warm records that are not timed, and then times the
publishes from each number of producers in --producers, one after the other on the same server, as many as
--counts gives for it. A producer is one
connection over TLS with one request outstanding; every record has --value-bytes bytes and an ID of 32 characters
that no other record has. A trial is run under one of these conditions:

  none         nothing else happens;
  same@R       another process opens R sessions a second on the same server and closes each when it is agreed,
               with nothing sent in it, for as long as the trial lasts. Every one is a whole agreement: nothing of
               an earlier session is used again;
  beside@R     the same process opens the same sessions on a second server of the same program, which serves
               nobody else. The machine does the same work as under same@R, the client's part of it included, and
               the server that is measured does none of it. What same@R loses against beside@R is what it costs
               that the sessions are agreed where the publishers are served; what beside@R loses against none is
               what the work costs the machine.

A round runs every condition once, and each round begins with another one. For every trial and number of producers
a line gives the acknowledged records per second (the count divided by the time from the first request to the last
acknowledgment), the latency of one request at p50, p95, p99 and p99.9, the sessions that were agreed while the
publishes were timed with the time one took at p50 and p99, and, on Linux, the processor time of the measured
server's threads by name with the time its loop was ready to run and had no processor. After the rounds the medians
are printed for every condition, and beside them the ratio to `none` and to `beside` at the same rate. With
--before a second program, an earlier build of the server, is run under every condition in the same rounds, and
each program's ratios are to its own `none` and `beside`. With --again every round runs `none` a second time for
each program, as `none-again`: how far that lies from `none` is how far two runs of the same thing lie apart.

The second form, --connect, says where the processor time of a new connection goes. A new server is given --held
connections that each hold --waits waiting reads, or none; then --new connections are opened and greeted and
nothing more, and then --new more are opened and greeted and each sends --waits waiting reads and a ping, as the
reconnection of server_load.py does. For both groups the processor time of each thread of the server is printed,
divided by the number of connections. This is done without TLS and with it, --repeats times each: what TLS adds is
the agreement, and what the held connections add is whatever the server does for all of them when one arrives.
Linux only: the time of a thread is read from /proc.

The third form, --idle, says what the connections a server merely holds cost those that publish. It is without
TLS, and may be given the Go server too, whose numbers stand beside the Rust server's. A trial starts a new
server, opens as many connections as the condition says, greets each and sends nothing more on it (no read
waits on them; a server ends such a connection after 60 seconds, and a trial is over long before), and then
times the publishes as the first form does, with those connections open. The conditions are each engine with
each number of --idle; the first number is run a second time for each engine under the label `again`, which
shows how far two runs of the same thing lie apart. A round runs every condition once and each round begins
with another one. The medians are printed for every condition with the ratio to the same engine's first
number. With --segmented each server makes a segmented store, as the published measurements do; the first
two forms take it too.

The script measures; it does not judge the numbers. Exit status: 0 every trial was served, 1 one was not, 2 the
measurement could not be made (the line printed says why).
"""
import argparse
import json
import os
import resource
import select
import selectors
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server_compare as sc  # noqa: E402

PUBLISH_OK, PING_OK = 0x81, 0x85
PING_ID = 9000
TOPIC = b"load"


class NotServed(Exception):
    pass


# Arguments every server of the run is started with, beside those of its form.
EXTRA = []


def short_root():
    """A short path: the socket's name must fit a unix address. As server_load.py takes it."""
    return tempfile.mkdtemp(prefix="dsh", dir=os.environ.get("DOSTOEVSKY_TEST_SHORT_DIR", "/tmp"))


def threads_ns(pid):
    """For each thread name of a process, the nanoseconds its threads have run and have waited for a processor.
    None where /proc does not say."""
    try:
        tasks = os.listdir("/proc/%d/task" % pid)
    except OSError:
        return None
    by = {}
    for task in tasks:
        try:
            with open("/proc/%d/task/%s/comm" % (pid, task)) as f:
                name = f.read().strip()
            with open("/proc/%d/task/%s/schedstat" % (pid, task)) as f:
                run, waited = (int(x) for x in f.read().split()[:2])
        except (OSError, ValueError):
            # A thread that ended while it was looked at.
            continue
        had = by.get(name, (0, 0))
        by[name] = (had[0] + run, had[1] + waited)
    return by


def spent(before, after):
    """What each thread name ran and waited between two looks, in nanoseconds. Threads that began in between
    count from nothing; those that ended in between are not counted."""
    if before is None or after is None:
        return None
    return {name: (run - before.get(name, (0, 0))[0], waited - before.get(name, (0, 0))[1])
            for name, (run, waited) in after.items()}


def greeted(server, what):
    c = server.connect()
    c.sendall(sc.hello())
    welcome = sc.receive(c, 17)
    if welcome is None or len(welcome) != 17 or welcome[:4] != b"DSTV" or welcome[4] != 0:
        c.close()
        raise NotServed("%s was not greeted: %r" % (what, welcome))
    return c


def answer(c, kind, what):
    """Reads one reply, which must be of `kind`."""
    header = sc.receive(c, 10)
    if header is None or len(header) != 10:
        raise NotServed("%s: the server closed the connection or cut a reply: %r" % (what, header))
    body = sc.receive(c, struct.unpack("<I", header[:4])[0]) or b""
    if header[4] != kind:
        raise NotServed("%s: reply of kind 0x%02x, want 0x%02x: %r" % (what, header[4], kind, body[:80]))


def percentile(sorted_values, q):
    """The value at or above which the share 1-q of the samples lies; with 2,048 samples p99.9 is the third slowest."""
    if not sorted_values:
        return float("nan")
    return sorted_values[min(len(sorted_values) - 1, int(len(sorted_values) * q))]


def median(values):
    values = sorted(values)
    if not values:
        return float("nan")
    middle = len(values) // 2
    return values[middle] if len(values) % 2 else (values[middle - 1] + values[middle]) / 2


def point(server, producers, count, value, tag):
    """Times `count` publishes from `producers` connections, each with one request outstanding. Returns the
    window of the timed part by the monotonic clock and the latencies in seconds."""
    conns = [greeted(server, "a producer's connection") for _ in range(producers)]
    waiting = selectors.DefaultSelector()
    try:
        sent, done, sent_at, latencies = 0, 0, {}, []

        def send(c):
            nonlocal sent
            sent += 1
            message_id = ("%s-%020d" % (tag, sent)).encode().rjust(32, b"0")[-32:]
            sent_at[c] = time.monotonic()
            c.sendall(sc.publish(sent, TOPIC, value, message_id=message_id))

        for c in conns:
            waiting.register(c, selectors.EVENT_READ)
        begun = time.monotonic()
        for c in conns[:count]:
            send(c)
        while done < count:
            ready = waiting.select(60)
            if not ready:
                raise NotServed("no publish was answered in 60 s, %d of %d done" % (done, count))
            for key, _ in ready:
                c = key.fileobj
                # A whole reply: the connection has one request outstanding, so nothing else can come on it.
                answer(c, PUBLISH_OK, "publish")
                latencies.append(time.monotonic() - sent_at[c])
                done += 1
                if sent < count:
                    send(c)
        ended = time.monotonic()
    finally:
        waiting.close()
        for c in conns:
            c.close()
    return begun, ended, latencies


def opener(path, trusted, rate):
    """The other process: opens `rate` sessions a second on the socket and closes each, until it is told to end,
    and then prints when each began and ended by the monotonic clock, and how many were not agreed."""
    going = [True]
    signal.signal(signal.SIGTERM, lambda *_: going.__setitem__(0, False))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.load_verify_locations(trusted)
    rows, failed, begun, asked = [], 0, time.monotonic(), 0
    sys.stdout.write("ready\n")
    sys.stdout.flush()
    while going[0]:
        # By the clock and not after the last one: a session that takes long does not make the next ones fewer.
        due = begun + asked / rate
        now = time.monotonic()
        if due > now:
            time.sleep(min(due - now, 0.05))
            continue
        asked += 1
        start = time.monotonic()
        c = socket.socket(socket.AF_UNIX)
        try:
            c.settimeout(20)
            c.connect(path)
            # No session is given to it, so nothing of an earlier one is used again.
            context.wrap_socket(c, server_hostname="localhost").close()
            rows.append((start, time.monotonic()))
        except (OSError, ssl.SSLError):
            failed += 1
            c.close()
    sys.stdout.write(json.dumps({"rows": rows, "failed": failed, "asked": asked}) + "\n")
    sys.stdout.flush()
    return 0


class Opening:
    """The process that opens sessions on a server, from now until `end`."""

    def __init__(self, server, rate):
        self.process = subprocess.Popen(
            [sys.executable, os.path.abspath(__file__), "--opener", server.path, server.trusted, str(rate)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if self.process.stdout.readline() != b"ready\n":
            said = self.end()
            raise NotServed("the process that opens sessions did not start: %r" % (said,))

    def end(self):
        """Ends it and returns what it reports, or what it said when it reports nothing that can be read."""
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
        try:
            out, err = self.process.communicate(timeout=60)
        except subprocess.TimeoutExpired:
            self.process.kill()
            out, err = self.process.communicate()
        try:
            return json.loads(out.decode().strip().splitlines()[-1])
        except (ValueError, IndexError):
            return err[-400:]


def trial(binary, condition, rate, o, tag):
    """One trial: a list of one result for each number of producers."""
    roots = [short_root()]
    servers, opening, results = [], None, []
    try:
        measured = sc.Server(binary, roots[0], ["+tls"] + EXTRA)
        servers.append(measured)
        opened_on = None
        if condition == "same":
            opened_on = measured
        elif condition == "beside":
            roots.append(short_root())
            opened_on = sc.Server(binary, roots[1], ["+tls"] + EXTRA)
            servers.append(opened_on)
        value = b"v" * o.value_bytes
        point(measured, 1, o.warm, value, tag + "w")
        if opened_on is not None:
            opening = Opening(opened_on, rate)
            # The sessions are being opened before the first timed request.
            time.sleep(0.2)
        windows = []
        for producers, count in zip(o.producers, o.counts):
            before = threads_ns(measured.process.pid)
            begun, ended, latencies = point(measured, producers, count, value, "%sp%d" % (tag, producers))
            windows.append((producers, count, begun, ended, sorted(latencies), spent(before, threads_ns(measured.process.pid))))
        told = opening.end() if opening is not None else {"rows": [], "failed": 0, "asked": 0}
        opening = None
        if not isinstance(told, dict):
            raise NotServed("the process that opens sessions reported nothing: %r" % (told,))
        for producers, count, begun, ended, latencies, threads in windows:
            agreed = sorted(end - start for start, end in told["rows"] if begun <= end <= ended)
            results.append({"producers": producers, "count": count, "rate": count / (ended - begun), "latencies": latencies,
                            "agreed": agreed, "seconds": ended - begun, "threads": threads, "failed": told["failed"]})
        for server in servers:
            status = server.stop()
            if status != 0:
                raise NotServed("a server ended with status %r" % (status,))
    finally:
        if opening is not None:
            opening.end()
        for server in servers:
            server.end()
        for root in roots:
            shutil.rmtree(root, ignore_errors=True)
    return results


def idle_trial(binary, held, o, tag):
    """One trial of the third form: a result for each number of producers, with `held` connections open."""
    root = short_root()
    conns, results = [], []
    try:
        server = sc.Server(binary, root, EXTRA)
        value = b"v" * o.value_bytes
        point(server, 1, o.warm, value, tag + "w")
        for _ in range(held):
            conns.append(greeted(server, "a held connection"))
        # The server has taken them all and is at rest.
        time.sleep(0.5)
        for producers, count in zip(o.producers, o.counts):
            before = threads_ns(server.process.pid)
            begun, ended, latencies = point(server, producers, count, value, "%sp%d" % (tag, producers))
            results.append({"producers": producers, "count": count, "rate": count / (ended - begun),
                            "latencies": sorted(latencies), "threads": spent(before, threads_ns(server.process.pid))})
        # Every held connection is still open: one the server had ended would have made the trial another one.
        waiting = select.poll()
        for c in conns:
            waiting.register(c, select.POLLIN | select.POLLHUP)
        ended_early = len(waiting.poll(0))
        if ended_early:
            raise NotServed("%d of the %d held connections were ended or written to by the server" % (ended_early, held))
        for c in conns:
            c.close()
        conns = []
        status = server.stop()
        if status != 0:
            raise NotServed("the server ended with status %r" % (status,))
    finally:
        for c in conns:
            c.close()
        if "server" in locals():
            server.end()
        shutil.rmtree(root, ignore_errors=True)
    return results


def idling(o):
    engines = [(name, binary) for name, binary in (("go", o.go), ("rust", o.rust)) if binary]
    conditions = []
    for name, binary in engines:
        conditions += [(name, binary, held, "%s held=%d" % (name, held)) for held in o.idle]
        conditions.append((name, binary, o.idle[0], "%s held=%d again" % (name, o.idle[0])))
    print("idle: %d rounds; each trial %d publishes untimed and then %s timed from %s producers, records of %d bytes, "
          "no TLS, on a unix socket, with the held connections greeted and silent; conditions: %s; %s; server "
          "arguments beside the socket and the directory: %s" % (
              o.rounds, o.warm, ",".join(str(c) for c in o.counts), ",".join(str(p) for p in o.producers), o.value_bytes,
              "; ".join(c[3] for c in conditions), where(), " ".join(EXTRA) or "none"))
    kept, failed = {}, False
    for n in range(o.rounds):
        turn = n % len(conditions)
        for at, (name, binary, held, text) in enumerate(conditions[turn:] + conditions[:turn]):
            try:
                results = idle_trial(binary, held, o, "r%d%s%d%d" % (n + 1, name[0], held, at))
            except sc.CannotCompare as e:
                print("cannot measure: %s" % e)
                return 2
            except (NotServed, OSError) as e:
                print("condition=[%s] round=%d NOT SERVED: %s: %s" % (text, n + 1, type(e).__name__, e))
                failed = True
                continue
            for r in results:
                us = [1e6 * percentile(r["latencies"], q) for q in (0.50, 0.95, 0.99, 0.999)]
                total = "" if r["threads"] is None else " server_processor_us_per_publish=%.1f" % (
                    sum(run for run, _ in r["threads"].values()) / 1e3 / r["count"])
                print("condition=[%s] round=%d producers=%d count=%d rate=%.1f p50_us=%.1f p95_us=%.1f p99_us=%.1f "
                      "p999_us=%.1f%s%s" % (text, n + 1, r["producers"], r["count"], r["rate"], us[0], us[1], us[2], us[3],
                                           total, thread_text(r["threads"])))
                sys.stdout.flush()
                kept.setdefault((text, r["producers"]), []).append((r["rate"], us[2], us[0]))
    print("medians over the rounds, each with its ratio to the same engine with the first number held; a ratio of "
          "rates above 1 and a ratio of p99 below 1 are the better")
    for producers in o.producers:
        for name, binary, held, text in conditions:
            got = kept.get((text, producers))
            base = kept.get(("%s held=%d" % (name, o.idle[0]), producers))
            if not got:
                continue
            rate_m, p99_m, p50_m = (median([g[i] for g in got]) for i in range(3))
            line = "median producers=%d condition=[%s] trials=%d rate=%.1f p50_us=%.1f p99_us=%.1f" % (
                producers, text, len(got), rate_m, p50_m, p99_m)
            if base and got is not base:
                line += " against_first[rate=%.3f p50=%.3f p99=%.3f]" % (
                    rate_m / median([g[0] for g in base]), p50_m / median([g[2] for g in base]),
                    p99_m / median([g[1] for g in base]))
            print(line)
    return 1 if failed else 0


def thread_text(threads, per=1e6, unit="ms"):
    """The threads' processor time by name, the largest first, and the time the loop was ready and did not run."""
    if threads is None:
        return ""
    ran = " ".join("%s=%.1f" % (name.replace(" ", "_"), run / per)
                   for name, (run, _) in sorted(threads.items(), key=lambda item: -item[1][0]) if run > 0)
    loop = threads.get("dostoevsky-loop")
    waited = " loop_ready_not_running_%s=%.1f" % (unit, loop[1] / per) if loop else ""
    return " threads_%s[%s]%s" % (unit, ran, waited)


def where():
    """The directory the servers' directories are made in, and the file system it is on where the system says."""
    parent = os.environ.get("DOSTOEVSKY_TEST_SHORT_DIR", "/tmp")
    kind = "not known"
    try:
        said = subprocess.run(["stat", "-f", "-c", "%T", parent], capture_output=True, text=True, timeout=10)
        if said.returncode == 0 and said.stdout.strip():
            kind = said.stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        pass
    return "the servers' directories in %s, file system %s" % (parent, kind)


def label(condition, rate):
    return condition if condition.startswith("none") else "%s@%d" % (condition, rate)


def rounds(o):
    # With --before two programs are measured, each under every condition, in the same rounds.
    engines = [("before:", o.before), ("after:", o.rust)] if o.before else [("", o.rust)]
    conditions = []
    for prefix, binary in engines:
        conditions.append((prefix, binary, "none", 0))
        for rate in o.rates:
            conditions += [(prefix, binary, "beside", rate), (prefix, binary, "same", rate)]
        if o.again:
            # The control: `none` a second time, which shows how far two runs of the same thing lie apart.
            conditions.append((prefix, binary, "none-again", 0))
    print("handshakes: %d rounds; each trial %d publishes untimed and then %s timed from %s producers, records of "
          "%d bytes, every connection over TLS on a unix socket; conditions %s; %s" % (
              o.rounds, o.warm, ",".join(str(c) for c in o.counts), ",".join(str(p) for p in o.producers), o.value_bytes,
              " ".join(prefix + label(c, r) for prefix, _, c, r in conditions), where()))
    kept, failed = {}, False
    for n in range(o.rounds):
        # Each round begins with another condition.
        turn = n % len(conditions)
        for prefix, binary, condition, rate in conditions[turn:] + conditions[:turn]:
            name = prefix + label(condition, rate)
            try:
                results = trial(binary, "none" if condition == "none-again" else condition, rate, o,
                                "r%d%s%s%d" % (n + 1, prefix[:1], "g" if condition == "none-again" else condition[0], rate))
            except sc.CannotCompare as e:
                print("cannot measure: %s" % e)
                return 2
            except (NotServed, OSError, ssl.SSLError) as e:
                print("condition=%s round=%d NOT SERVED: %s: %s" % (name, n + 1, type(e).__name__, e))
                failed = True
                continue
            for r in results:
                us = [1e6 * percentile(r["latencies"], q) for q in (0.50, 0.95, 0.99, 0.999)]
                print("condition=%s round=%d producers=%d count=%d rate=%.1f p50_us=%.1f p95_us=%.1f p99_us=%.1f p999_us=%.1f "
                      "sessions=%d sessions_per_s=%.1f session_p50_ms=%.2f session_p99_ms=%.2f sessions_failed_in_trial=%d%s" % (
                          name, n + 1, r["producers"], r["count"], r["rate"], us[0], us[1], us[2], us[3],
                          len(r["agreed"]), len(r["agreed"]) / r["seconds"],
                          1e3 * percentile(r["agreed"], 0.50), 1e3 * percentile(r["agreed"], 0.99), r["failed"],
                          thread_text(r["threads"])))
                sys.stdout.flush()
                kept.setdefault((name, r["producers"]), []).append((r["rate"], us[2], us[0]))
    print("medians over the rounds; a ratio of rates above 1 and a ratio of p99 below 1 are the better")
    for producers in o.producers:
        for prefix, _, condition, rate in conditions:
            name = prefix + label(condition, rate)
            got = kept.get((name, producers))
            if not got:
                continue
            rate_m, p99_m, p50_m = (median([g[i] for g in got]) for i in range(3))
            line = "median producers=%d condition=%s trials=%d rate=%.1f p50_us=%.1f p99_us=%.1f" % (
                producers, name, len(got), rate_m, p50_m, p99_m)
            # Each program against itself: with nothing else, and with the same sessions opened beside it.
            for other in ("none", "beside@%d" % rate):
                against = kept.get((prefix + other, producers))
                if against and prefix + other != name:
                    line += " against_%s[rate=%.3f p99=%.3f]" % (
                        other, rate_m / median([g[0] for g in against]), p99_m / median([g[1] for g in against]))
            print(line)
    return 1 if failed else 0


def connect_cost(binary, tls, held, o):
    """One server: the processor time of its threads for connections that are greeted, and for connections that
    are greeted and send waiting reads, each divided by the connections; with `held` connections waiting or none."""
    root = short_root()
    conns = []
    try:
        server = sc.Server(binary, root, (["+tls"] if tls else []) + EXTRA)
        pid = server.process.pid
        # The longest a read may wait; one server lives a few seconds.
        wait_ms = 30000
        # One record, so that the topic is there, and the reads wait at its end.
        first = greeted(server, "the first connection")
        conns.append(first)
        first.sendall(sc.publish(1, TOPIC, b"v"))
        answer(first, PUBLISH_OK, "the publish before the reads")
        reads = b"".join(sc.read(1000 + i, TOPIC, 1, wait_ms=wait_ms) for i in range(o.waits)) + sc.frame(sc.PING, PING_ID)
        for _ in range(held):
            c = greeted(server, "a held connection")
            conns.append(c)
            c.sendall(reads)
        for c in conns[1:]:
            answer(c, PING_OK, "the ping after a held connection's reads")
        # The threads that were given the reads reach their sleep.
        time.sleep(1)
        costs = []
        for sends in (False, True):
            before, new = threads_ns(pid), []
            for _ in range(o.new):
                c = greeted(server, "a new connection")
                new.append(c)
                if sends:
                    c.sendall(reads)
            if sends:
                for c in new:
                    answer(c, PING_OK, "the ping after a new connection's reads")
            # What the server still does for them after the last answer is theirs.
            time.sleep(0.2)
            costs.append(spent(before, threads_ns(pid)))
            conns += new
        for c in conns:
            c.close()
        conns = []
        status = server.stop()
        if status != 0:
            raise NotServed("the server ended with status %r" % (status,))
    finally:
        for c in conns:
            c.close()
        if "server" in locals():
            server.end()
        shutil.rmtree(root, ignore_errors=True)
    return costs


def connecting(o):
    if threads_ns(os.getpid()) is None:
        print("cannot measure: the time of a thread is read from /proc, which this system does not have")
        return 2
    print("connect: %d new connections greeted, then %d more greeted with %d waiting reads and a ping each; with no "
          "other connection and with %d that hold %d waiting reads each; without TLS and with it; %d times each. "
          "Processor time of the server's threads for one new connection, in microseconds; %s" % (
              o.new, o.new, o.waits, o.held, o.waits, o.repeats, where()))
    failed = False
    totals = {}
    for n in range(o.repeats):
        for tls in (False, True):
            for held in (0, o.held):
                try:
                    costs = connect_cost(o.rust, tls, held, o)
                except sc.CannotCompare as e:
                    print("cannot measure: %s" % e)
                    return 2
                except (NotServed, OSError, ssl.SSLError) as e:
                    print("tls=%s held=%d repeat=%d NOT SERVED: %s: %s" % (tls, held, n + 1, type(e).__name__, e))
                    failed = True
                    continue
                for what, threads in zip(("greeted", "greeted_with_reads"), costs):
                    total = sum(run for run, _ in threads.values()) / 1e3 / o.new
                    print("tls=%s held=%d repeat=%d new=%s total_us=%.0f%s" % (
                        "yes" if tls else "no", held, n + 1, what, total, thread_text(threads, 1e3 * o.new, "us")))
                    sys.stdout.flush()
                    totals.setdefault((tls, held, what), []).append(total)
    print("medians, microseconds of the server's processor time for one new connection")
    for what in ("greeted", "greeted_with_reads"):
        for held in (0, o.held):
            plain, secure = totals.get((False, held, what)), totals.get((True, held, what))
            if plain and secure:
                print("median new=%s held=%d without_tls_us=%.0f with_tls_us=%.0f tls_adds_us=%.0f" % (
                    what, held, median(plain), median(secure), median(secure) - median(plain)))
    return 1 if failed else 0


def numbers(text):
    return [int(part) for part in text.split(",") if part]


def main():
    if len(sys.argv) == 5 and sys.argv[1] == "--opener":
        return opener(sys.argv[2], sys.argv[3], float(sys.argv[4]))
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--rust", required=True)
    parser.add_argument("--before", help="the first form only: an earlier build of the Rust server, measured in the same rounds; "
                        "its conditions are named before:, those of --rust after:")
    parser.add_argument("--again", action="store_true", help="the first form only: `none` is run a second time in every round, as none-again")
    parser.add_argument("--go", help="the third form only: the Go server, measured beside the Rust one")
    parser.add_argument("--idle", type=numbers, help="the third form: the numbers of connections held, the first the one the others are compared with")
    parser.add_argument("--segmented", action="store_true", help="every server makes a segmented store")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--rates", type=numbers, default=[50, 200], help="sessions opened a second, each a pair of conditions")
    parser.add_argument("--producers", type=numbers, default=[1, 32])
    parser.add_argument("--counts", type=numbers, default=[2048, 16384], help="timed publishes, one number for each of --producers")
    parser.add_argument("--warm", type=int, default=64, help="publishes before them that are not timed")
    parser.add_argument("--value-bytes", type=int, default=512)
    parser.add_argument("--connect", action="store_true", help="the second form: where a new connection's time goes")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--new", type=int, default=64)
    parser.add_argument("--held", type=int, default=880)
    parser.add_argument("--waits", type=int, default=4)
    o = parser.parse_args()
    if not shutil.which("openssl"):
        print("cannot measure: the certificate is made with the openssl command, which is not found")
        return 2
    if o.segmented:
        EXTRA.append("-segmented")
    if o.idle is not None:
        # The server's default: 1024 connections. The producers and the one that publishes untimed are among them.
        if not o.idle or min(o.idle) < 0 or max(o.idle) + max(o.producers) + 1 > 1024:
            print("cannot measure: the held connections and the producers together are more than the server's 1024 connections")
            return 2
        if len(o.counts) != len(o.producers) or min(o.producers + o.counts + [o.warm, o.rounds]) < 1:
            print("cannot measure: --counts has one number for each of --producers, and every number is at least 1")
            return 2
        need = max(o.idle) + max(o.producers) + 64
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        if soft < need:
            if hard != resource.RLIM_INFINITY and hard < need:
                print("cannot measure: %d descriptors are needed and %d are allowed" % (need, hard))
                return 2
            resource.setrlimit(resource.RLIMIT_NOFILE, (need, hard))
        return idling(o)
    if o.connect:
        # The server's defaults: 4096 waiting reads and 1024 connections, of which one publishes the first record.
        if (o.held + o.new) * o.waits > 4096 or o.held + 2 * o.new + 1 > 1024:
            print("cannot measure: %d held and twice %d new connections, with %d waiting reads on the held and on half "
                  "of the new, are more than the server's 4096 waits or its 1024 connections" % (o.held, o.new, o.waits))
            return 2
        # The script holds one descriptor for each connection, and the server one more.
        need = o.held + 2 * o.new + 64
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        if soft < need:
            if hard != resource.RLIM_INFINITY and hard < need:
                print("cannot measure: %d descriptors are needed and %d are allowed" % (need, hard))
                return 2
            resource.setrlimit(resource.RLIMIT_NOFILE, (need, hard))
        return connecting(o)
    if len(o.counts) != len(o.producers) or min(o.producers + o.counts + [o.warm, o.rounds]) < 1 or min(o.rates + [1]) < 1:
        print("cannot measure: --counts has one number for each of --producers, and every number is at least 1")
        return 2
    return rounds(o)


if __name__ == "__main__":
    sys.exit(main())
