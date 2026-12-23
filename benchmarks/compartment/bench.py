"""Compartment commits by batch size: throughput, p99 ack, reopen latency and peak RSS.

usage: bench.py control=DIR candidate=DIR [--repeats 5]

Each DIR holds a `pydostoevsky` module built with the sdk18 feature. Every cell runs in a process of its own, the
builds alternate within a repeat, and the vault is made under TMPDIR, which chooses the disk measured. One JSON line
per cell goes to standard output, then the median of each build and batch size.

Group cells (several threads on one `GroupWriter`, B=1) run only where the module has one.
"""
import json
import os
import platform
import resource
import statistics
import subprocess
import sys
import tempfile
import threading
import time

# batch size -> commits timed in a cell
CELLS = {1: 2000, 64: 400, 1024: 60}
CALLERS = (1, 8, 16)
KEY = bytes([4]) * 32
TEXT = ("ginger tea at noon " * 8)[:128]


def rows(first, count):
    return "".join(f"lab/doc/r{n}\t1\t{TEXT}\n" for n in range(first, first + count)).encode()


def percentile(sorted_values, q):
    return sorted_values[min(len(sorted_values) - 1, round(q * (len(sorted_values) - 1)))]


def cell(path, batch, callers):
    import pydostoevsky as sdk

    commits = CELLS[batch]
    batches = [rows(i * batch, batch) for i in range(commits)]
    vault = sdk.Vault.open(path)
    c = vault.compartment("bench", KEY)
    target = c.into_writer() if callers else c
    acks = []

    def publish(mine):
        for data in mine:
            start = time.perf_counter()
            target.put_many(data)
            acks.append(time.perf_counter() - start)

    started = time.perf_counter()
    if callers:
        threads = [threading.Thread(target=publish, args=(batches[n::callers],)) for n in range(callers)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
    else:
        publish(batches)
    elapsed = time.perf_counter() - started
    target.flush()
    target.close()
    start = time.perf_counter()
    c = vault.compartment("bench", KEY)
    reopen = time.perf_counter() - start
    found = c.search("ginger", 1)
    c.close()
    assert len(acks) == commits and found, "the cell lost its rows"
    acks.sort()
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    print(json.dumps(dict(
        commits=commits,
        rows_per_s=round(commits * batch / elapsed),
        p50_ack_us=round(percentile(acks, 0.50) * 1e6),
        p99_ack_us=round(percentile(acks, 0.99) * 1e6),
        reopen_ms=round(reopen * 1e3, 2),
        peak_rss_kib=peak // 1024 if sys.platform == "darwin" else peak,
    )))


def run(module, batch, callers):
    with tempfile.TemporaryDirectory(prefix="compartment-bench-") as scratch:
        done = subprocess.run(
            [sys.executable, os.path.abspath(__file__), "--cell", os.path.join(scratch, "vault"), str(batch), str(callers)],
            env=dict(os.environ, PYTHONPATH=module, PYTHONDONTWRITEBYTECODE="1"),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        return dict(failed=done.stderr.strip().splitlines()[-1][:200])
    return json.loads(done.stdout)


def main(argv):
    builds, repeats = [], 5
    args = iter(argv)
    for a in args:
        if a == "--repeats":
            repeats = int(next(args))
        else:
            name, _, directory = a.partition("=")
            builds.append((name, os.path.abspath(directory)))
    if not builds:
        sys.exit(__doc__)
    has_writer = {
        name: subprocess.run(
            [sys.executable, "-c", "import pydostoevsky as s, sys; sys.exit(not hasattr(s, 'GroupWriter'))"],
            env=dict(os.environ, PYTHONPATH=d)).returncode == 0
        for name, d in builds
    }
    print(json.dumps(dict(host=platform.platform(), python=platform.python_version(), repeats=repeats,
                          tmpdir=tempfile.gettempdir())))
    cells = [(b, 0) for b in CELLS] + [(1, n) for n in CALLERS]
    seen = {}
    for repeat in range(repeats):
        for batch, callers in cells:
            for name, directory in builds if repeat % 2 == 0 else builds[::-1]:
                if callers and not has_writer[name]:
                    continue
                line = dict(build=name, batch=batch, callers=callers, repeat=repeat, **run(directory, batch, callers))
                print(json.dumps(line), flush=True)
                seen.setdefault((batch, callers, name), []).append(line)
    for (batch, callers, name), lines in sorted(seen.items()):
        good = [x for x in lines if "failed" not in x]
        median = {k: statistics.median(x[k] for x in good)
                  for k in ("rows_per_s", "p50_ack_us", "p99_ack_us", "reopen_ms", "peak_rss_kib")} if good else {}
        print(json.dumps(dict(median_of=len(good), failed=len(lines) - len(good), build=name, batch=batch,
                              callers=callers, **median)))


if __name__ == "__main__":
    if sys.argv[1:2] == ["--cell"]:
        cell(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]))
    else:
        main(sys.argv[1:])
