# Does a sync return before the acknowledgment leaves?

A configuration file says what a server was asked to do. `sync_proof.py` reads a system-call trace of the running
server and says what it did: for every reply the server wrote to a client, whether a sync of the disk returned
between the arrival of the request and the start of the reply.

It is used for the engine comparison of `benchmarks/clients`: one traced trial an engine, apart from the timed
trials. A traced trial is never a performance figure.

## Taking the trace

The trial driver starts the server from the path in `BENCH_<ENGINE>_SERVER` (for Kafka, the `java` under
`BENCH_JAVA_HOME`). Point that at a wrapper that starts the same server under `strace`, one output file a server:

```sh
#!/bin/sh
exec strace -f -ttt -T -yy -s 0 \
  -e trace=openat,read,readv,recvfrom,recvmsg,write,writev,pwrite64,pwritev,pwritev2,sendto,sendmsg,sendmmsg,sendfile,fsync,fdatasync,sync_file_range,msync,sync,syncfs,io_uring_enter,io_submit \
  -o "/path/to/traces/server.$$.trace" /path/to/the/server "$@"
```

- `-f` follows every thread, `-ttt` gives each call its start time, `-T` how long it took, `-yy` the file or the
  connection behind each descriptor. The tool needs all four.
- `-s 0` keeps every string out of the trace, so no token and no record bytes are in it.
- Run a short trial with a fixed count, so that the replies can be counted against the records:
  `BENCH_SKIP_SMOKE=1 BENCH_TARGET=300 BENCH_WINDOW=0 BENCH_ROUNDS=1 STOP_WAIT=60 sh benchmarks/clients/run.sh`.
  A server stopped through `strace` may be reported as not stopping cleanly; the trace is what counts.

Then:

```sh
python3 benchmarks/syncproof/sync_proof.py /path/to/traces/*.trace
```

## Reading the report

**The rule.** A reply is `synced` when, between the arrival of its request and the start of the reply, the server

1. wrote to a file, in a call that started at or after the request arrived and wrote at least one byte, and
2. that write reached the disk before the reply started: by an `fsync` or `fdatasync` of the same file, or a `sync`
   or `syncfs`, that started at or after the write ended and returned 0 before the reply started; or because the
   file was opened with `O_SYNC` or `O_DSYNC`, in which case the write itself is the sync.

Otherwise it is `not synced`. A sync of another file does not count. Nor does a sync of the right file that was
already running when the record was written, a sync of what was written before the request arrived (a flusher on a
timer), a sync that failed or never returned, or one that returned after the reply started. `msync` and
`sync_file_range` are never counted, and are listed when the trace has them: writes to mapped memory are not in the
trace, so nothing can be tied to an `msync`, and `sync_file_range` does not ask the device to flush.

For each trace the tool prints the calls it saw, the files opened with `O_SYNC` or `O_DSYNC`, the files whose sync
made a reply synced, three synced replies in full (the write, the sync, the reply), and two counts.

- **by last request**: a reply is the first write on a connection after a request; its request arrived when the
  last read that returned before the reply started returned. Further writes before the next request are the same
  reply; a write that failed (`EAGAIN`, for one) is not a reply. Exact when a connection carries one request at a
  time: one producer, or one connection a producer.
- **paired by order**: for a connection that carries many requests in flight. The bytes read are cut into requests
  of one size, each write of a multiple of the reply size answers the oldest requests waiting, and each of those
  replies is classed by the rule, from that request's arrival to the write. A line is printed for every couple of
  sizes that pairs the connection wholly, so the publishes have their line and the read-back that follows them on
  the same connection has its own, which is `not synced`, as it should be.

The figure to read is the count of `synced` replies against the records the trial acknowledged. Replies to set-up
requests and to the read-back are `not synced` for every engine.

## What it cannot show

- **Which file holds the record.** Any file written and synced inside a request's window makes its reply `synced`.
  The report names the files whose sync counted; check that the name is the engine's log and not a file of
  metadata that happens to be written and synced for every request.
- A server whose sync is not a system call of its own (for example one that submits it through `io_uring`), or
  that writes its log through mapped memory: the trace shows no sync the tool can tie to a write, and the tool
  reports `not synced`. That is the tool's limit, not a finding about the server.
- "Paired by order" assumes replies leave in the order the requests arrived, one write a reply, and requests and
  replies of a fixed size counted in bytes. Where that does not hold (a text protocol, a reply in two writes,
  `sendmmsg`) it prints no line, and the proof is the one-producer trace.
- Two files of the same name (the same path opened twice, once with `O_DSYNC` and once without) are one file to it.
- It shows that a sync call returned, not what the device did with it.

## Test

```sh
make syncproof-test
```

It is part of `make verify`.

The tests write their own traces. One shape, a connection with three publishes and then ten reads of old records
(so that the read-back's sizes are the most frequent on the connection), is run with the sync before each reply and
after it, with a sync that failed and one that never returned, with a file opened with `O_DSYNC` by a relative path
in place of any sync call, with writes to it that failed, and with writes on the connection that failed. Others are
written call by call: a sync of another file, a sync that began before the record was written, a sync of older
data, `sync()`, `msync` and `sync_file_range`, a reader thread already blocked in the next read, and a reply sent
in two writes.
