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

For each trace the tool prints the calls it saw, the files opened with `O_SYNC` or `O_DSYNC`, and two counts.

- **by last request**: each reply is `synced` when a sync returned after the last request read on that connection
  and before the reply started. This is exact when a connection carries one request at a time: one producer, or
  one connection a producer.
- **paired by order**: for a connection that carries many requests in flight. The bytes read are cut into requests
  of one size, each write of a multiple of the reply size answers the oldest requests waiting, and each of those
  replies is `synced` when a sync returned between that request's arrival and the write. A line is printed for
  every couple of sizes that pairs the connection wholly, so the publishes have their line and the read-back that
  follows them on the same connection has its own, which is `not synced`, as it should be.

Only what succeeded counts. A sync call counts if it returned 0; one that failed or never returned synced nothing
and is listed among the calls as such. A write to a file opened with `O_SYNC` or `O_DSYNC` counts as a sync if it
wrote at least one byte; such a file is known by the name its descriptor is given in the trace, which is why the
trace needs `-yy`. A write on a connection that failed (`EAGAIN`, for one) is not a reply.

The figure to read is the count of `synced` replies against the records the trial acknowledged. Replies to set-up
requests and to the read-back are `not synced` for every engine.

## What it cannot show

- A server whose sync is not a system call of its own (for example one that submits it through `io_uring`): the
  trace shows no sync and the tool reports `not synced`. That is the tool's limit, not a finding about the server.
- "Paired by order" assumes replies leave in the order the requests arrived, and requests and replies of a fixed
  size. Where sizes vary (a text protocol) it prints nothing useful, and the proof is the one-producer trace.
- It shows that a sync call returned, not what the device did with it.

## Test

```sh
make syncproof-test
```

It is part of `make verify`.

The test writes its own traces: a connection with three publishes and then ten reads of old records, so that the
read-back's sizes are the most frequent on the connection, with the sync before each reply and after it, with a
sync that failed and one that never returned, with a file opened with `O_DSYNC` in place of any sync call and with
writes to it that failed, and with writes on the connection that failed.
