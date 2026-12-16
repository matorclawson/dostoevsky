# Cutover measurement: the rules

These rules were written and committed before the first run. They decide whether a release may call the Rust engine
the default. The result is in `RESULT.md` beside this file once the run is made; a run that does not follow these
rules is not a result.

## What is compared

`dostoevsky-server` of the Go engine and `dostoevsky-server` of the Rust engine, both built from the same commit,
on the same machine, in the same run.

- Go: `CGO_ENABLED=0 go build ./cmd/dostoevsky-server`, the pinned Go release, `GOMAXPROCS` unset (two processors).
- Rust: `cargo build --release --bin dostoevsky-server`, the pinned toolchain, the workspace's release profile.
- Both are started by the same helper (`benchmarks/embedded/cmd/serve`) with the same arguments:
  `-segmented -listen 127.0.0.1:PORT -data DIR`, a new empty directory for every trial, a token in the environment,
  no TLS. Neither gets any other flag or setting, so each runs at its defaults.

## The machine

Linux on ARM64 with 2 processors, less than 4 GiB of memory, and the data directory on local ext4. The run records
the kernel, the processor count, the memory, the filesystem of the data directory and both toolchains. Nothing else
runs on the machine during the run. A run on any other kind of machine is reported and does not decide.

## The workload

The harness is `benchmarks/idpublish/peers.py` with the engine `native`, as in the published acceptance run of the
Go engine: Python clients over the wire protocol on loopback, one connection per producer, every producer with one
request outstanding.

- A record is 512 bytes with a 32-character ID. One record per request. Every ID is new.
- A trial starts a new server, publishes 64 records untimed, then times 2,048 records at 1 producer and 2,048 at 32
  producers. An odd round times 1 producer first, an even round 32 first.
- After the timed part the server is killed with SIGKILL while eight producers are publishing, started again on the
  same directory, and every record it acknowledged in the trial is read back and compared. A trial whose read-back
  differs fails; it prints no result line.
- 5 rounds. In a round each engine has one trial; an odd round runs Go first, an even round runs Rust first.
- Before the rounds, one short trial of each engine (128 records per point) is run and not timed. If it fails, no
  round is run.
- Nothing is run again. A failed trial is printed as failed, and the run then has no verdict.

After the five rounds, five more rounds compare the Go server with itself (the same binary under two labels). They
are a control that shows how much two trials of one engine differ on this machine. They are printed and do not
enter the verdict.

## What is reported, for every trial

Acknowledged records per second (2,048 divided by the time from the first request to the last acknowledgment),
latency of one request at p50, p95, p99 and p99.9 (2,048 samples per point; p99.9 is the third slowest), resident
memory when the server is ready, peak resident memory at the end of each point, resident memory at the end of each
point, and how many records were verified after the kill. Every trial line is published as printed.

## The verdict

The Rust engine passes when all three hold:

1. **Throughput.** In every round, at 1 producer and at 32 producers, the Rust trial's records per second are at
   least the Go trial's of the same round. That is 10 comparisons, and all 10 must hold.
2. **p99.** At 1 producer and at 32 producers, the median over the five rounds of the Rust trials' p99 is no higher
   than the median of the Go trials' p99.
3. **Durability.** Both servers ran with the same arguments, and every trial of both read back every acknowledged
   record after the kill.

Memory is reported and not judged.

The comparison of rule 1 is within a round because the two trials of a round run one after the other, and rates on
one machine drift over a run. The stricter reading, the slowest Rust trial against the fastest Go trial, is printed
beside it and does not decide.

If the Rust engine does not pass, the result prints the gap: for each producer count the ratio of the medians, the
worst round, and how many rounds held. A release then does not call the Rust engine the default.

## How to run

On the machine described above, from the repository root:

```sh
make cutover-measure        # builds both servers and the helper, runs, writes .dev/cutover/cutover.log
python3 benchmarks/cutover/verdict.py .dev/cutover/cutover.log
```
