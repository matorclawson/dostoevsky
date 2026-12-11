#!/usr/bin/env python3
"""Does a sync complete before the acknowledgment leaves? Reads one `strace -f -ttt -T -yy` file of a server.

  sync_proof.py TRACE [TRACE...]

For every TCP or unix connection of the traced server: each reply (a write-like call on the socket) is classed by what
completed between the request before it (the last read-like call on that socket that returned data) and the reply's
start: `synced` when at least one fsync, fdatasync, sync_file_range, msync, sync or syncfs returned in between, or a
write-like call on a file opened with O_SYNC or O_DSYNC; `not synced` otherwise. A sync counts only if it
returned 0 and such a write only if it returned more than 0: a call that failed or never returned synced nothing,
and a socket write that failed is not a reply. A file opened with O_SYNC or O_DSYNC is known by the name its
descriptor is given in the trace, so the trace must be taken with -yy. Replies to reads of old records and to
metadata requests are `not synced` in every engine, so the figure to read is the count of synced replies against the
number of records the trial acknowledged, and the excerpt, which shows the calls in order. The raw trace is the receipt.

That first rule ("by last request") is exact when a connection carries one request at a time (one producer, or one
connection per producer). A client that keeps many requests in flight on ONE connection breaks it: a later request's
read can fall between a sync and an earlier request's reply. For such connections a second count is printed, "paired
by order", for protocols whose publish request and reply have a fixed size on the wire:
  F is one of the four most frequent sizes of a read on the connection and R one of the four most frequent sizes
  of a write on it: every such couple is tried and each that pairs WHOLLY is printed (every write of k*R bytes
  paired, no request left over, at least two), so the publishes and the read-back that follows them on the same
  connection each have their line, and the read-back's is `not synced`
  (until 11 Dec 2026 only the most frequent of each was tried, which at 8 and 32 producers were the read-back's
  sizes and not the publishes': no line was printed then);
  from the first read after the last write that precedes the first write of k*R bytes (a handshake's answer), the
  bytes read are cut into requests of F bytes, each with the time the read holding its last byte returned (a request
  split over two reads is carried over; before 11 Dec 2026 cutting began at the first read that was a multiple of F,
  which is the wrong byte when an earlier read held part of a request);
  a write of k*R bytes answers the k oldest requests not yet answered; each of those replies is `synced` when a sync
  returned between that request's arrival and the write's start;
  pairing stops at the first write, after a reply was paired, that is not a multiple of R or would answer more
  requests than are waiting (the read-back begins).
It assumes replies leave in the order the requests arrived. `paired` should equal the records the trial acknowledged;
when it does not (sizes that vary, as in a text protocol), this count says nothing and the first rule at one producer
is the proof.
"""
import bisect, collections, re, sys

HEAD = re.compile(r"^(\d+)\s+(\d+\.\d+)\s+(.*)$")
CALL = re.compile(r"^(\w+)\((.*)$")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)$")
RET = re.compile(r"\)\s+=\s+(-?\d+|\?)(?:.*?<(\d+\.\d+)>)?\s*$")
FD = re.compile(r"^(\d+)<([^>]*(?:>[^,<]*)?)>")
OPENED = re.compile(r"\)\s+=\s+\d+<(.*?)>(?:\s+<\d+\.\d+>)?\s*$")  # the file behind a returned descriptor (-yy)
SYNCS = {"fsync", "fdatasync", "sync_file_range", "msync", "sync", "syncfs"}
OUT = {"write", "writev", "pwrite64", "pwritev", "pwritev2", "sendto", "sendmsg", "sendmmsg", "sendfile"}
IN = {"read", "readv", "recvfrom", "recvmsg", "recvmmsg"}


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


def paired(io, fsize, rsize, sync_ends):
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
                    i = bisect.bisect_left(sync_ends, arrived)  # the first sync that returned at or after the arrival
                    c["synced" if i < len(sync_ends) and sync_ends[i] <= start else "not synced"] += 1
            elif c["paired"]:
                break
    c["requests left unanswered when pairing stopped"] = len(queue)
    # Whole: every write of k*R bytes from the start of the cutting was paired and no request was left over. Only
    # such a couple of sizes describes the connection; the others are sizes that happen to divide.
    c["whole"] = int(len(queue) == 0 and c["paired"] == sum(x[3] // rsize for x in io[begin:] if x[0] and x[3] % rsize == 0))
    return c


def main(paths):
    for path in paths:
        evs = sorted(events(path), key=lambda e: e["end"] if e["name"] in SYNCS else e["start"])
        dsync, counts = set(), collections.Counter()
        last_in, last_sync, last_sync_line = {}, 0.0, ""
        socks = collections.defaultdict(collections.Counter)
        excerpt, taking = [], 0
        # sizes per connection, for the count paired by order
        sizes_in, sizes_out = collections.defaultdict(collections.Counter), collections.defaultdict(collections.Counter)
        for e in evs:
            f = FD.match(e["args"])
            if f and is_socket(f.group(2)) and e["ret"].isdigit() and int(e["ret"]) > 0:
                (sizes_in if e["name"] in IN else sizes_out if e["name"] in OUT else collections.defaultdict(collections.Counter))[f.group(2)][int(e["ret"])] += 1
        traffic, sync_ends = collections.defaultdict(list), []  # per connection: (is a write, start, end, bytes)
        for e in evs:
            n = e["name"]
            counts[n] += 1
            if n in ("openat", "open") and re.search(r"O_D?SYNC", e["args"]) and e["ret"].isdigit():
                # The file is named by what the call returned (`= 7</data/seg.log>`, from -yy), which is how every
                # later call on the descriptor names it. The path argument is not used: -s 0 cuts it to nothing
                # and it may be relative.
                opened = OPENED.search(e["raw"].rstrip("\n"))
                if opened:
                    dsync.add(opened.group(1))
                else:
                    counts["O_SYNC/O_DSYNC opens the trace does not name (strace needs -yy)"] += 1
            f = FD.match(e["args"])
            desc = f.group(2) if f else ""
            if n in SYNCS:
                # Only a sync that returned 0 synced anything: one that failed (-1 EIO) or never returned (?) did not.
                if e["ret"] == "0":
                    last_sync, last_sync_line = e["end"], e["raw"]
                    sync_ends.append(e["end"])
                    counts["sync calls"] += 1
                else:
                    counts["sync calls that failed or did not return"] += 1
            elif n in OUT and f and not is_socket(desc) and desc in dsync:
                if wrote(e["ret"]):
                    last_sync, last_sync_line = e["end"], e["raw"]
                    sync_ends.append(e["end"])
                    counts["writes on O_SYNC/O_DSYNC files"] += 1
                else:
                    counts["writes on O_SYNC/O_DSYNC files that failed or did not return"] += 1
            elif n in IN and f and is_socket(desc) and e["ret"].lstrip("-").isdigit() and int(e["ret"]) > 0:
                last_in[desc] = e["end"]
                traffic[desc].append((False, e["start"], e["end"], int(e["ret"])))
            elif n in OUT and f and is_socket(desc) and not wrote(e["ret"]):
                counts["socket writes that failed or did not return (not replies)"] += 1
            elif n in OUT and f and is_socket(desc):
                traffic[desc].append((True, e["start"], e["end"], int(e["ret"])))
                since = last_in.get(desc)
                if since is None:
                    socks[desc]["replies before any request"] += 1
                elif since <= last_sync <= e["start"]:
                    socks[desc]["synced"] += 1
                    if len(excerpt) < 40 and socks[desc]["synced"] in (50, 51, 52):
                        excerpt.append("   sync returned  " + last_sync_line.rstrip())
                        excerpt.append("   reply started  " + e["raw"].rstrip())
                else:
                    socks[desc]["not synced"] += 1
        print("== %s" % path)
        print("calls: " + ", ".join("%s=%d" % kv for kv in sorted(counts.items())))
        print("files opened with O_SYNC or O_DSYNC: %s" % (", ".join(sorted(dsync)) or "none"))
        tot = collections.Counter()
        for desc, c in sorted(socks.items(), key=lambda kv: -sum(kv[1].values()))[:12]:
            print("by last request, connection %s: %s" % (desc, ", ".join("%s=%d" % kv for kv in sorted(c.items()))))
        for c in socks.values():
            tot.update(c)
        print("all connections, by last request: %s" % (", ".join("%s=%d" % kv for kv in sorted(tot.items())) or "no socket replies seen"))
        sync_ends.sort()
        found = []
        for desc, io in traffic.items():
            for fsize, _ in sizes_in[desc].most_common(4):
                for rsize, _ in sizes_out[desc].most_common(4):
                    c = paired(io, fsize, rsize, sync_ends)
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
