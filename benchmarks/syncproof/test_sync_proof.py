#!/usr/bin/env python3
"""Tests of sync_proof.py on traces written here, line by line, in strace's `-f -ttt -T -yy -s 0` form.

  make syncproof-test      (or, beside sync_proof.py: python3 -m unittest test_sync_proof.py)

One connection carries a handshake, a few publishes and then a long read-back, so that the read-back's sizes are the
most frequent sizes on the connection (the case an early form of the tool got wrong). The publishes must have their
line in "paired by order", and it must say `synced` only by the tool's rule: a write made after the request arrived
reached the disk before the reply started, by a sync of the same file that began after the write and returned 0, or
because the file is opened with O_SYNC or O_DSYNC. The second half of this file writes traces call by call for what
breaks that rule: a sync of another file, one that began too early, one of older data, a reader thread that is
already waiting for the next request, a reply sent in two writes.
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
      "dsync"         no sync call: the file is opened with O_DSYNC, by a relative path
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
    # The server opens its log by a relative path; the full name is in what the call returns (-yy).
    line(t - 0.5, 'openat(AT_FDCWD</srv/data>, "segment-0.log", %s, 0644)' % flags, "7<%s>" % LOG, 0.00003)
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
    def test_a_file_opened_with_o_dsync_by_a_relative_path_is_known_by_its_descriptor(self):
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


# ---- Traces written call by call, for what the fixed shape above cannot show ----------------------------------------
META = "/srv/data/meta.json"
ROUNDS = 5


def call(pid, at, text, ret, took):
    return "%d %.6f %s = %s <%.6f>" % (pid, at, text, ret, took)


def request(pid, at, size=REQUEST):
    return call(pid, at, 'read(5<%s>, ""..., 65536)' % CONN, size, 0.00001)


def reply(pid, at, size=REPLY):
    return call(pid, at, 'write(5<%s>, ""..., %d)' % (CONN, size), size, 0.00001)


def record(pid, at, name=LOG):
    return call(pid, at, 'pwrite64(7<%s>, ""..., %d, 0)' % (name, REQUEST), REQUEST, 0.00002)


def fsync(pid, at, name=LOG):
    return call(pid, at, "fsync(7<%s>)" % name, 0, 0.0005)


def rounds(one_round, count=ROUNDS):
    """count requests, one every 10 ms from second 2000; one_round(t, i) gives the lines of request i."""
    return "".join(line + "\n" for i in range(count) for line in one_round(2000.0 + 0.01 * i, i))


ALL_SYNCED = "all connections, by last request: synced=%d" % ROUNDS
NONE_SYNCED = "all connections, by last request: not synced=%d" % ROUNDS
PAIRED = "paired by order, connection %s (request %d bytes, reply %d bytes): " % (CONN, REQUEST, REPLY)
PAIRED_SYNCED = PAIRED + "paired=%d, requests left unanswered when pairing stopped=0, synced=%d" % (ROUNDS, ROUNDS)
PAIRED_NOT = PAIRED + "not synced=%d, paired=%d, requests left unanswered when pairing stopped=0" % (ROUNDS, ROUNDS)
FILES = "files whose sync made a reply synced (by last request): "


class TheSyncMustBeOfTheWriteMadeForTheRequest(unittest.TestCase):
    def test_a_write_then_a_sync_of_its_file_then_the_reply_is_synced(self):
        lines = report(rounds(lambda t, i: [request(1, t), record(1, t + 0.0001), fsync(1, t + 0.0002), reply(1, t + 0.001)]))
        self.assertIn(ALL_SYNCED, lines)
        self.assertIn(PAIRED_SYNCED, lines)
        self.assertIn(FILES + "%s=%d" % (LOG, ROUNDS), lines)

    def test_a_sync_of_another_file_does_not_count(self):
        # The record is written and never synced; a second thread syncs a file nothing was written to.
        lines = report(rounds(lambda t, i: [request(1, t), record(1, t + 0.0001), fsync(2, t + 0.0002, META), reply(1, t + 0.001)]))
        self.assertIn(NONE_SYNCED, lines)
        self.assertIn(PAIRED_NOT, lines)
        self.assertIn(FILES + "none", lines)

    def test_a_sync_that_started_before_the_write_ended_does_not_count(self):
        # The sync of the right file is already running when the record is written: it may not hold it.
        lines = report(rounds(lambda t, i: [request(1, t), fsync(2, t + 0.00005), record(1, t + 0.0001), reply(1, t + 0.001)]))
        self.assertIn(NONE_SYNCED, lines)
        self.assertIn(PAIRED_NOT, lines)

    def test_a_sync_of_what_was_written_before_the_request_arrived_does_not_count(self):
        # A flusher on a timer: the file was written before this request arrived, and is synced inside its window.
        lines = report(rounds(lambda t, i: [record(2, t - 0.002), request(1, t), fsync(2, t + 0.0002), reply(1, t + 0.001)]))
        self.assertIn(NONE_SYNCED, lines)
        self.assertIn(PAIRED_NOT, lines)

    def test_a_sync_of_everything_counts_for_any_file(self):
        lines = report(rounds(lambda t, i: [request(1, t), record(1, t + 0.0001), call(1, t + 0.0002, "sync()", 0, 0.0005), reply(1, t + 0.001)]))
        self.assertIn(ALL_SYNCED, lines)
        self.assertIn(FILES + "%s=%d" % (LOG, ROUNDS), lines)

    def test_msync_and_sync_file_range_are_listed_and_not_counted(self):
        flags = "SYNC_FILE_RANGE_WAIT_BEFORE|SYNC_FILE_RANGE_WRITE|SYNC_FILE_RANGE_WAIT_AFTER"
        lines = report(rounds(lambda t, i: [
            request(1, t), record(1, t + 0.0001),
            call(1, t + 0.0002, "sync_file_range(7<%s>, 0, %d, %s)" % (LOG, REQUEST, flags), 0, 0.0001),
            call(1, t + 0.0004, "msync(0x7f0000000000, 4096, MS_SYNC)", 0, 0.0001),
            reply(1, t + 0.001)]))
        self.assertIn(NONE_SYNCED, lines)
        self.assertIn("not counted as syncs (see the rule): msync=%d, sync_file_range=%d" % (ROUNDS, ROUNDS), lines)


class RequestsAndReplies(unittest.TestCase):
    def test_a_reader_thread_already_blocked_in_the_next_read_does_not_hide_the_request(self):
        # Thread 1 only reads: as soon as a request has arrived it is back in read(), which returns when the NEXT
        # request arrives, after the reply to this one has left. Thread 2 writes, syncs and replies.
        def one(t, i):
            lines = [request(1, t)] if i == 0 else []
            if i < ROUNDS - 1:
                lines.append('1 %.6f read(5<%s>, ""..., 65536 <unfinished ...>' % (t + 0.00002, CONN))
            lines += [record(2, t + 0.0001), fsync(2, t + 0.0002), reply(2, t + 0.001)]
            if i < ROUNDS - 1:
                lines.append("1 %.6f <... read resumed>) = %d <0.009980>" % (t + 0.01, REQUEST))
            return lines

        lines = report(rounds(one))
        self.assertIn(ALL_SYNCED, lines)
        self.assertIn(PAIRED_SYNCED, lines)

    def test_a_reply_sent_in_two_writes_is_one_reply(self):
        # A header of 4 bytes and a body of 12; only every second record is synced.
        def one(t, i):
            sync = [fsync(1, t + 0.0002)] if i % 2 == 0 else []
            return [request(1, t), record(1, t + 0.0001)] + sync + [reply(1, t + 0.001, 4), reply(1, t + 0.0011, 12)]

        lines = report(rounds(one, 6))
        self.assertIn("all connections, by last request: further writes of a reply already counted=6, not synced=3, synced=3", lines)


if __name__ == "__main__":
    unittest.main()
