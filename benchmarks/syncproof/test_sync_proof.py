#!/usr/bin/env python3
"""Tests of sync_proof.py on traces written here, line by line, in strace's `-f -ttt -T -yy -s 0` form.

  python3 -m unittest test_sync_proof.py      (beside sync_proof.py)

The case the tool got wrong until 11 Dec 2026: one connection that carries a few publishes and then a long read-back,
so that the read-back's sizes are the most frequent sizes on the connection. The publishes must still have their line
in "paired by order", and it must say `synced` only when the sync returned before the reply started.
"""
import contextlib, io, os, tempfile, unittest

import sync_proof

CONN = "TCP:[127.0.0.1:9000->127.0.0.1:50000]"
PUBLISHES, READS_BACK = 3, 10
REQUEST, REPLY = 100, 16          # a publish on the wire
ASK, RECORD = 24, 116             # one read-back request and its answer


def trace(sync_before_reply):
    """One server thread: a handshake, PUBLISHES publishes with one fsync each, then READS_BACK reads of old records."""
    out, t = [], 1000.0

    def line(at, call, ret, took):
        out.append("4242 %.6f %s = %d <%.6f>" % (at, call, ret, took))

    def recv(at, size):
        line(at, 'read(5<%s>, ""..., 65536)' % CONN, size, 0.00001)

    def send(at, size):
        line(at, 'write(5<%s>, ""..., %d)' % (CONN, size), size, 0.00001)

    recv(t, 40)
    send(t + 0.001, 20)
    for _ in range(PUBLISHES):
        t += 0.01
        recv(t, REQUEST)
        line(t + 0.0001, 'pwrite64(7</data/segment-0.log>, ""..., %d, 0)' % REQUEST, REQUEST, 0.00002)
        if sync_before_reply:
            line(t + 0.0002, "fsync(7</data/segment-0.log>)", 0, 0.001)   # returns at t + 0.0012
            send(t + 0.002, REPLY)
        else:
            send(t + 0.002, REPLY)
            line(t + 0.003, "fsync(7</data/segment-0.log>)", 0, 0.001)    # returns after the reply left
    for _ in range(READS_BACK):
        t += 0.01
        recv(t, ASK)
        send(t + 0.001, RECORD)
    return "\n".join(out) + "\n"


def report(text):
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "server.trace")
        with open(path, "w") as f:
            f.write(text)
        printed = io.StringIO()
        with contextlib.redirect_stdout(printed):
            sync_proof.main([path])
    return printed.getvalue().splitlines()


def paired_lines(lines):
    return [x for x in lines if x.startswith("paired by order, ")]


class ReadBackSizesAreTheMostFrequent(unittest.TestCase):
    def test_the_publishes_have_their_line_and_are_synced(self):
        lines = report(trace(sync_before_reply=True))
        self.assertIn(
            "paired by order, connection %s (request %d bytes, reply %d bytes): "
            "paired=%d, requests left unanswered when pairing stopped=0, synced=%d" % (CONN, REQUEST, REPLY, PUBLISHES, PUBLISHES),
            lines,
        )

    def test_the_read_back_has_its_line_and_is_not_synced(self):
        lines = report(trace(sync_before_reply=True))
        self.assertIn(
            "paired by order, connection %s (request %d bytes, reply %d bytes): "
            "not synced=%d, paired=%d, requests left unanswered when pairing stopped=0" % (CONN, ASK, RECORD, READS_BACK, READS_BACK),
            lines,
        )

    def test_no_other_couple_of_sizes_is_printed(self):
        # Sizes that happen to divide (the handshake's, or a request size against the other reply size) do not pair
        # wholly and must not have a line.
        self.assertEqual(len(paired_lines(report(trace(sync_before_reply=True)))), 2)

    def test_a_sync_that_returns_after_the_reply_is_not_counted(self):
        lines = report(trace(sync_before_reply=False))
        self.assertIn(
            "paired by order, connection %s (request %d bytes, reply %d bytes): "
            "not synced=%d, paired=%d, requests left unanswered when pairing stopped=0" % (CONN, REQUEST, REPLY, PUBLISHES, PUBLISHES),
            lines,
        )

    def test_by_last_request_agrees_on_one_request_at_a_time(self):
        lines = report(trace(sync_before_reply=True))
        # The handshake's answer and the read-back are `not synced`; the publishes are `synced`.
        self.assertIn(
            "all connections, by last request: not synced=%d, synced=%d" % (1 + READS_BACK, PUBLISHES), lines
        )
        self.assertIn("calls: fsync=%d, pwrite64=%d, read=%d, sync calls=%d, write=%d" % (
            PUBLISHES, PUBLISHES, 1 + PUBLISHES + READS_BACK, PUBLISHES, 1 + PUBLISHES + READS_BACK), lines)


if __name__ == "__main__":
    unittest.main()
