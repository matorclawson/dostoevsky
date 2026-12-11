#!/usr/bin/env python3
"""Tests of sync_proof.py on traces written here, line by line, in strace's `-f -ttt -T -yy -s 0` form.

  make syncproof-test      (or, beside sync_proof.py: python3 -m unittest test_sync_proof.py)

One connection carries a handshake, a few publishes and then a long read-back, so that the read-back's sizes are the
most frequent sizes on the connection (the case an early form of the tool got wrong). The publishes must have their
line in "paired by order", and it must say `synced` only when something that synced returned before the reply
started: a sync call that returned 0, or a write that moved bytes to a file opened with O_SYNC or O_DSYNC.
"""
import contextlib, io, os, tempfile, unittest

import sync_proof

CONN = "TCP:[127.0.0.1:9000->127.0.0.1:50000]"
LOG = "/srv/data/segment-0.log"
PUBLISHES, READS_BACK = 3, 10
REQUEST, REPLY = 100, 16          # a publish on the wire
ASK, RECORD = 24, 116             # one read-back request and its answer


def trace(sync="before", refused_socket_writes=False):
    """One server thread: a handshake, PUBLISHES publishes, then READS_BACK reads of old records.

    sync: how each publish reaches the disk before or after its reply.
      "before"        fsync returns 0 before the reply starts
      "after"         fsync returns 0 after the reply left
      "failed"        fsync returns -1 EIO before the reply starts
      "unreturned"    fsync is cut off by the end of the trace and never returns
      "dsync"         no sync call: the file is opened with O_DSYNC, as the trace shows it under -s 0 -yy
      "dsync-failed"  the same file, and every write to it returns -1 ENOSPC
    refused_socket_writes: before every read-back answer, one write on the socket that returns -1 EAGAIN.
    """
    out, t = [], 1000.0

    def line(at, call, ret, took):
        out.append("4242 %.6f %s = %s <%.6f>" % (at, call, ret, took))

    def recv(at, size):
        line(at, 'read(5<%s>, ""..., 65536)' % CONN, size, 0.00001)

    def send(at, size):
        line(at, 'write(5<%s>, ""..., %d)' % (CONN, size), size, 0.00001)

    flags = "O_WRONLY|O_CREAT|O_APPEND" + ("|O_DSYNC" if sync.startswith("dsync") else "")
    # -s 0 leaves nothing of the path argument; the name is in what the call returns.
    line(t - 0.5, 'openat(AT_FDCWD</srv/data>, ""..., %s, 0644)' % flags, "7<%s>" % LOG, 0.00003)
    recv(t, 40)
    send(t + 0.001, 20)
    for _ in range(PUBLISHES):
        t += 0.01
        recv(t, REQUEST)
        wrote = "-1 ENOSPC (No space left on device)" if sync == "dsync-failed" else REQUEST
        line(t + 0.0001, 'pwrite64(7<%s>, ""..., %d, 0)' % (LOG, REQUEST), wrote, 0.00002)
        if sync == "before":
            line(t + 0.0002, "fsync(7<%s>)" % LOG, 0, 0.001)   # returns at t + 0.0012
        elif sync == "failed":
            line(t + 0.0002, "fsync(7<%s>)" % LOG, "-1 EIO (Input/output error)", 0.001)
        elif sync == "unreturned":
            out.append("4243 %.6f fsync(7<%s> <unfinished ...>" % (t + 0.0002, LOG))
        send(t + 0.002, REPLY)
        if sync == "after":
            line(t + 0.003, "fsync(7<%s>)" % LOG, 0, 0.001)    # returns after the reply left
    for _ in range(READS_BACK):
        t += 0.01
        recv(t, ASK)
        if refused_socket_writes:
            line(t + 0.0005, 'write(5<%s>, ""..., %d)' % (CONN, RECORD), "-1 EAGAIN (Resource temporarily unavailable)", 0.000005)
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


def publishes(synced):
    """The "paired by order" line of the publishes, all synced or none."""
    counts = (
        "paired=%d, requests left unanswered when pairing stopped=0, synced=%d" % (PUBLISHES, PUBLISHES)
        if synced
        else "not synced=%d, paired=%d, requests left unanswered when pairing stopped=0" % (PUBLISHES, PUBLISHES)
    )
    return "paired by order, connection %s (request %d bytes, reply %d bytes): %s" % (CONN, REQUEST, REPLY, counts)


def by_last_request(synced):
    """The handshake's answer and the read-back are never synced; the publishes are, or are not."""
    if synced:
        return "all connections, by last request: not synced=%d, synced=%d" % (1 + READS_BACK, PUBLISHES)
    return "all connections, by last request: not synced=%d" % (1 + READS_BACK + PUBLISHES)


def calls(lines):
    return next(x for x in lines if x.startswith("calls: "))


class ReadBackSizesAreTheMostFrequent(unittest.TestCase):
    def test_the_publishes_have_their_line_and_are_synced(self):
        self.assertIn(publishes(synced=True), report(trace("before")))

    def test_the_read_back_has_its_line_and_is_not_synced(self):
        lines = report(trace("before"))
        self.assertIn(
            "paired by order, connection %s (request %d bytes, reply %d bytes): "
            "not synced=%d, paired=%d, requests left unanswered when pairing stopped=0" % (CONN, ASK, RECORD, READS_BACK, READS_BACK),
            lines,
        )

    def test_no_other_couple_of_sizes_is_printed(self):
        # Sizes that happen to divide (the handshake's, or a request size against the other reply size) do not pair
        # wholly and must not have a line.
        lines = report(trace("before"))
        self.assertEqual(len([x for x in lines if x.startswith("paired by order, ")]), 2)

    def test_a_sync_that_returns_after_the_reply_is_not_counted(self):
        self.assertIn(publishes(synced=False), report(trace("after")))

    def test_by_last_request_agrees_on_one_request_at_a_time(self):
        lines = report(trace("before"))
        self.assertIn(by_last_request(synced=True), lines)
        self.assertEqual(
            calls(lines),
            "calls: fsync=%d, openat=1, pwrite64=%d, read=%d, sync calls=%d, write=%d"
            % (PUBLISHES, PUBLISHES, 1 + PUBLISHES + READS_BACK, PUBLISHES, 1 + PUBLISHES + READS_BACK),
        )


class OnlyWhatSucceededCounts(unittest.TestCase):
    def test_a_sync_that_failed_before_the_reply_synced_nothing(self):
        lines = report(trace("failed"))
        self.assertIn(publishes(synced=False), lines)
        self.assertIn(by_last_request(synced=False), lines)
        self.assertIn("sync calls that failed or did not return=%d" % PUBLISHES, calls(lines))
        self.assertNotIn("sync calls=", calls(lines))

    def test_a_sync_that_never_returned_synced_nothing(self):
        lines = report(trace("unreturned"))
        self.assertIn(publishes(synced=False), lines)
        self.assertIn(by_last_request(synced=False), lines)

    def test_a_socket_write_that_failed_is_not_a_reply(self):
        lines = report(trace("before", refused_socket_writes=True))
        # The same counts as without the refused writes: none of them is a reply, synced or not.
        self.assertIn(by_last_request(synced=True), lines)
        self.assertIn(publishes(synced=True), lines)
        self.assertIn("socket writes that failed or did not return (not replies)=%d" % READS_BACK, calls(lines))


class FilesOpenedToSyncEveryWrite(unittest.TestCase):
    def test_a_file_opened_with_o_dsync_is_known_from_a_trace_taken_with_s_0_and_yy(self):
        lines = report(trace("dsync"))
        self.assertIn("files opened with O_SYNC or O_DSYNC: %s" % LOG, lines)
        self.assertIn(publishes(synced=True), lines)
        self.assertIn(by_last_request(synced=True), lines)
        self.assertIn("writes on O_SYNC/O_DSYNC files=%d" % PUBLISHES, calls(lines))

    def test_a_file_opened_without_it_is_not_one(self):
        lines = report(trace("after"))
        self.assertIn("files opened with O_SYNC or O_DSYNC: none", lines)

    def test_a_write_to_such_a_file_that_failed_synced_nothing(self):
        lines = report(trace("dsync-failed"))
        self.assertIn("files opened with O_SYNC or O_DSYNC: %s" % LOG, lines)
        self.assertIn(publishes(synced=False), lines)
        self.assertIn("writes on O_SYNC/O_DSYNC files that failed or did not return=%d" % PUBLISHES, calls(lines))


if __name__ == "__main__":
    unittest.main()
