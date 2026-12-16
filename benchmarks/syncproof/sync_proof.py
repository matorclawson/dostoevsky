#!/usr/bin/env python3
"""Is a record on disk before its acknowledgment leaves? Reads `strace -f -ttt -T -yy` files of a server.

  sync_proof.py TRACE [TRACE...]

THE RULE. A reply is `synced` when, between the arrival of its request and the start of the reply, the server
  1. wrote to a file (a write-like call that started at or after the request arrived and wrote at least one byte), and
  2. that write reached the disk before the reply started: a sync of THE SAME FILE (fsync or fdatasync on a descriptor
     the trace gives the same name), or of everything (sync, syncfs), that started at or after the write ended and
     returned 0 before the reply started; or the file was opened with O_SYNC or O_DSYNC, in which case the write
     itself is the sync.
Otherwise it is `not synced`. So a sync of another file does not count, nor a sync of the right file that started
before the write ended (it may not hold it), nor one that failed or never returned, nor one that returned after the
reply started. Not counted as syncs at all, and listed when present: msync (writes to mapped memory are not in the
trace, so no write can be tied to it) and sync_file_range (it does not ask the device to flush).

What the rule cannot know is WHICH file holds the record: any file written and synced in the window counts. The
report therefore names the files whose sync counted, and the excerpt shows the write, the sync and the reply of three
synced replies; the reader checks that the file is the engine's log. Files are known by the name the trace gives
their descriptor, so the trace must be taken with -yy.

Replies to reads of old records and to set-up requests are `not synced` in every engine, so the figure to read is the
count of synced replies against the number of records the trial acknowledged. The raw trace is the receipt.

Two counts are printed for each connection.

"By last request": a reply is every first write on the connection after a request (a read that returned data); its
request arrived when the last read that returned before the reply started returned. Further writes before the next
request belong to the same reply and are not counted again; a write that failed (EAGAIN) is not a reply. This count
is exact when a connection carries one request at a time (one producer, or one connection per producer). A client
that keeps many requests in flight on ONE connection breaks it: a later request's read falls before an earlier
request's reply.

"Paired by order", for such connections, when the publish request and its reply have a fixed size on the wire:
  F is one of the four most frequent sizes of a read on the connection and R one of the four most frequent sizes
  of a write on it: every such couple is tried and each that pairs WHOLLY is printed (every write of k*R bytes
  paired, no request left over, at least two), so the publishes and the read-back that follows them on the same
  connection each have their line, and the read-back's is `not synced`;
  from the first read after the last write that precedes the first write of k*R bytes (a handshake's answer), the
  bytes read are cut into requests of F bytes, each arriving when the read holding its last byte returned (a request
  split over two reads is carried over);
  a write of k*R bytes answers the k oldest requests not yet answered, and each of those replies is classed by the
  rule above, from that request's arrival to the write's start;
  pairing stops at the first write, after a reply was paired, that is not a multiple of R or would answer more
  requests than are waiting (the read-back begins).
It assumes replies leave in the order the requests arrived, each in one write. `paired` should equal the records the
trial acknowledged; when it does not (sizes that vary, as in a text protocol), this count says nothing and the first
count at one producer is the proof.
"""
import bisect, collections, re, sys

HEAD = re.compile(r"^(\d+)\s+(\d+\.\d+)\s+(.*)$")
CALL = re.compile(r"^(\w+)\((.*)$")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)$")
RET = re.compile(r"\)\s+=\s+(-?\d+|\?)(?:.*?<(\d+\.\d+)>)?\s*$")
FD = re.compile(r"^(\d+)<([^>]*(?:>[^,<]*)?)>")
OPENED = re.compile(r"\)\s+=\s+\d+<(.*?)>(?:\s+<\d+\.\d+>)?\s*$")  # the file behind a returned descriptor (-yy)
SYNCS_OF_A_FILE = {"fsync", "fdatasync"}
SYNCS_OF_EVERYTHING = {"sync", "syncfs"}
NOT_COUNTED = {"msync", "sync_file_range"}
OUT = {"write", "writev", "pwrite64", "pwritev", "pwritev2", "sendto", "sendmsg", "sendmmsg", "sendfile"}
IN = {"read", "readv", "recvfrom", "recvmsg", "recvmmsg"}

Durable = collections.namedtuple("Durable", "written at file write_line sync_line")  # one write that reached the disk


def wrote(ret):
    """A write-like call that moved at least one byte: not one that failed (-1 EAGAIN) or did not return (?)."""
    return ret.isdigit() and int(ret) > 0


def is_socket(desc):
    return desc.startswith(("TCP:", "TCPv6:", "UNIX:", "UNIX-STREAM:"))


def events(path):
    pending = {}
    with open(path, errors="replace") as trace:
        lines = trace.readlines()
    for raw in lines:
        m = HEAD.match(raw.rstrip("\n"))
        if not m:
            continue
        pid, ts, rest = m.group(1), float(m.group(2)), m.group(3)
        r = RESUMED.match(rest)
        if r:
            name, start, args = pending.pop((pid, r.group(1)), (r.group(1), ts, ""))
            ret = RET.search(rest)
            yield dict(pid=pid, name=name, start=start, end=ts, args=args, ret=ret.group(1) if ret else "?", raw=raw)
            continue
        c = CALL.match(rest)
        if not c:
            continue
        name, args = c.group(1), c.group(2)
        if rest.endswith("<unfinished ...>"):
            pending[(pid, name)] = (name, ts, args)
            continue
        ret = RET.search(rest)
        dur = float(ret.group(2)) if ret and ret.group(2) else 0.0
        yield dict(pid=pid, name=name, start=ts, end=ts + dur, args=args, ret=ret.group(1) if ret else "?", raw=raw)


def first_to_return(calls):
    """calls: (start, end, line). Returns f(t): of the calls that start at or after t, the one that returns first."""
    calls = sorted(calls)
    starts = [c[0] for c in calls]
    best = [None] * (len(calls) + 1)
    for i in range(len(calls) - 1, -1, -1):
        best[i] = calls[i] if best[i + 1] is None or calls[i][1] <= best[i + 1][1] else best[i + 1]
    return lambda t: best[bisect.bisect_left(starts, t)]


def on_disk(file_writes, file_syncs, whole_syncs, dsync):
    """Returns f(arrived, reply_started): the Durable that makes a reply synced by the rule, or None.

    For every write that wrote: the moment it was on disk is when the first sync of its file, or of everything, that
    started at or after the write ended, returned; for a file opened with O_SYNC or O_DSYNC it is when the write
    itself returned. A reply is synced when one write that started at or after its request arrived was on disk by
    the time the reply started.
    """
    everything = first_to_return(whole_syncs)
    points = []
    for name, writes in file_writes.items():
        same_file = first_to_return(file_syncs.get(name, []))
        for start, end, line in writes:
            covering = [s for s in (same_file(end), everything(end)) if s]
            if name in dsync:
                covering.append((end, end, "(the file is opened to sync every write)\n"))
            if covering:
                sync = min(covering, key=lambda s: s[1])
                points.append(Durable(start, sync[1], name, line, sync[2]))
    points.sort(key=lambda p: p.written)
    written = [p.written for p in points]
    earliest = [None] * (len(points) + 1)  # of the writes from i on, the one that was on disk first
    for i in range(len(points) - 1, -1, -1):
        earliest[i] = points[i] if earliest[i + 1] is None or points[i].at <= earliest[i + 1].at else earliest[i + 1]

    def synced(arrived, reply_started):
        p = earliest[bisect.bisect_left(written, arrived)]
        return p if p is not None and p.at <= reply_started else None

    return synced


def paired(io, fsize, rsize, synced):
    """The count "paired by order" of one connection for requests of fsize bytes and replies of rsize bytes."""
    queue, carry, c = collections.deque(), 0, collections.Counter()
    # Cutting starts after what came before the first reply of this size (a handshake and its answer), so that a read
    # holding several requests, or part of one, is cut at the right bytes from the first request on.
    first = next((i for i, x in enumerate(io) if x[0] and x[3] % rsize == 0), None)
    if first is None:
        return c
    begin = max((i + 1 for i, x in enumerate(io[:first]) if x[0]), default=0)
    for is_write, start, end, size in io[begin:]:
        if not is_write:
            carry += size
            while carry >= fsize:
                carry -= fsize
                queue.append(end)
        else:
            if size % rsize == 0 and size // rsize <= len(queue):
                for _ in range(size // rsize):
                    arrived = queue.popleft()
                    c["paired"] += 1
                    c["synced" if synced(arrived, start) else "not synced"] += 1
            elif c["paired"]:
                break
    c["requests left unanswered when pairing stopped"] = len(queue)
    # Whole: every write of k*R bytes from the start of the cutting was paired and no request was left over. Only
    # such a couple of sizes describes the connection; the others are sizes that happen to divide.
    c["whole"] = int(len(queue) == 0 and c["paired"] == sum(x[3] // rsize for x in io[begin:] if x[0] and x[3] % rsize == 0))
    return c


def main(paths):
    for path in paths:
        dsync, counts = set(), collections.Counter()
        file_writes, file_syncs, whole_syncs = collections.defaultdict(list), collections.defaultdict(list), []
        reads, writes = collections.defaultdict(list), collections.defaultdict(list)  # per connection
        for e in sorted(events(path), key=lambda e: e["start"]):
            n = e["name"]
            counts[n] += 1
            if n in ("openat", "open") and re.search(r"O_D?SYNC", e["args"]) and e["ret"].isdigit():
                # The file is named by what the call returned (`= 7</data/seg.log>`, from -yy), which is how every
                # later call on the descriptor names it. The path argument may be relative.
                opened = OPENED.search(e["raw"].rstrip("\n"))
                if opened:
                    dsync.add(opened.group(1))
                else:
                    counts["O_SYNC/O_DSYNC opens the trace does not name (strace needs -yy)"] += 1
            f = FD.match(e["args"])
            desc = f.group(2) if f else ""
            if n in SYNCS_OF_A_FILE or n in SYNCS_OF_EVERYTHING:
                # Only a sync that returned 0 synced anything: one that failed (-1 EIO) or never returned (?) did not.
                if e["ret"] != "0":
                    counts["sync calls that failed or did not return"] += 1
                elif n in SYNCS_OF_EVERYTHING:
                    counts["sync calls"] += 1
                    whole_syncs.append((e["start"], e["end"], e["raw"]))
                elif f:
                    counts["sync calls"] += 1
                    file_syncs[desc].append((e["start"], e["end"], e["raw"]))
                else:
                    counts["sync calls on a descriptor the trace does not name (strace needs -yy)"] += 1
            elif n in OUT and f and not is_socket(desc):
                if wrote(e["ret"]):
                    file_writes[desc].append((e["start"], e["end"], e["raw"]))
                    if desc in dsync:
                        counts["writes on O_SYNC/O_DSYNC files"] += 1
                elif desc in dsync:
                    counts["writes on O_SYNC/O_DSYNC files that failed or did not return"] += 1
            elif n in IN and f and is_socket(desc) and wrote(e["ret"]):
                reads[desc].append((e["start"], e["end"], int(e["ret"])))
            elif n in OUT and f and is_socket(desc):
                if wrote(e["ret"]):
                    writes[desc].append((e["start"], e["end"], int(e["ret"]), e["raw"]))
                else:
                    counts["socket writes that failed or did not return (not replies)"] += 1
        synced = on_disk(file_writes, file_syncs, whole_syncs, dsync)

        # By last request. A request arrived when its read RETURNED, so the reads are looked up by their end: a reader
        # thread that is already blocked in the next read when the reply leaves does not hide the request before it.
        socks, by_file, excerpt = collections.defaultdict(collections.Counter), collections.Counter(), []
        for desc, replies in writes.items():
            arrivals = sorted(r[1] for r in reads[desc])
            answered = -1
            for start, end, size, line in sorted(replies):
                request = bisect.bisect_right(arrivals, start) - 1  # the last request that had arrived
                if request < 0:
                    socks[desc]["writes before any request"] += 1
                elif request == answered:
                    socks[desc]["further writes of a reply already counted"] += 1
                else:
                    answered = request
                    how = synced(arrivals[request], start)
                    if how:
                        socks[desc]["synced"] += 1
                        by_file[how.file] += 1
                        if len(excerpt) < 60 and socks[desc]["synced"] in (50, 51, 52):
                            excerpt.append("   record written  " + how.write_line.rstrip())
                            excerpt.append("   sync returned   " + how.sync_line.rstrip())
                            excerpt.append("   reply started   " + line.rstrip())
                    else:
                        socks[desc]["not synced"] += 1

        print("== %s" % path)
        print("calls: " + ", ".join("%s=%d" % kv for kv in sorted(counts.items())))
        if any(counts[n] for n in NOT_COUNTED):
            print("not counted as syncs (see the rule): " + ", ".join("%s=%d" % (n, counts[n]) for n in sorted(NOT_COUNTED) if counts[n]))
        print("files opened with O_SYNC or O_DSYNC: %s" % (", ".join(sorted(dsync)) or "none"))
        tot = collections.Counter()
        for desc, c in sorted(socks.items(), key=lambda kv: -sum(kv[1].values()))[:12]:
            print("by last request, connection %s: %s" % (desc, ", ".join("%s=%d" % kv for kv in sorted(c.items()))))
        for c in socks.values():
            tot.update(c)
        print("all connections, by last request: %s" % (", ".join("%s=%d" % kv for kv in sorted(tot.items())) or "no socket replies seen"))
        print("files whose sync made a reply synced (by last request): %s" % (
            ", ".join("%s=%d" % kv for kv in sorted(by_file.items())) or "none"))

        # Paired by order. Each connection's reads, placed when they returned, and writes, placed when they started.
        found = []
        for desc in writes:
            io = sorted([(r[1], False, r[0], r[1], r[2]) for r in reads[desc]] + [(w[0], True, w[0], w[1], w[2]) for w in writes[desc]])
            io = [x[1:] for x in io]
            sizes_in = collections.Counter(r[2] for r in reads[desc])
            sizes_out = collections.Counter(w[2] for w in writes[desc])
            for fsize, _ in sizes_in.most_common(4):
                for rsize, _ in sizes_out.most_common(4):
                    c = paired(io, fsize, rsize, synced)
                    if c["paired"] >= 2 and c.pop("whole"):
                        found.append((desc, fsize, rsize, c))
        for desc, fsize, rsize, c in sorted(found, key=lambda x: -x[3]["paired"])[:16]:
            print("paired by order, connection %s (request %d bytes, reply %d bytes): %s" % (
                desc, fsize, rsize, ", ".join("%s=%d" % kv for kv in sorted(c.items()))))
        print("excerpt (replies 50 to 52 of a connection that were classed synced):")
        print("\n".join(excerpt) or "   none")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(sys.argv[1:])
