#!/usr/bin/env python3
"""Time a ranked-only open and its queries on SciFact, with the default and the paged checkpoint.

The script builds the module it measures, from the checkout it is in, and records its digest. A machine without the
toolchain can measure a module built elsewhere: `--build-only DIR` there, `--prebuilt DIR` here.

Each reading is a fresh process on a store saved before the run. The operating system's file cache is not dropped, so
this is the cost of a new process, not of a cold disk. See benchmarks/ranked/README.md."""

import argparse
import csv
import hashlib
import json
import math
import os
import platform
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

KEY = bytes(range(32))
ARMS = ("default", "paged")
LIMIT_MS = 15.0


def rows(path):
    with path.open() as f:
        return [json.loads(line) for line in f]


def queries(data):
    with (data / "qrels" / "test.tsv").open() as f:
        used = {r[0] for r in list(csv.reader(f, delimiter="\t"))[1:] if int(r[2]) > 0}
    return [r["text"] for r in rows(data / "queries.jsonl") if str(r["_id"]) in used]


def child(mode, arm, store, module, data, batch):
    sys.path.insert(0, module)
    import pydostoevsky

    def handle(create):
        c = pydostoevsky.Vault.open(store).ranked_only("bench", KEY, create=create)
        if arm == "paged":
            c.experimental_paged_ranked(True)
        return c

    now = time.perf_counter_ns
    data = Path(data)
    if mode == "write":
        docs = [
            dict(id=f"lab/doc/k{i}", text=(r.get("title", "") + " " + r["text"]).strip(), order=i)
            for i, r in enumerate(rows(data / "corpus.jsonl"), 1)
        ]
        c = handle(True)
        for at in range(0, len(docs), batch):
            c.put_documents(docs[at : at + batch])
        c.flush_ranked("unicode1")
        assert c.rank_status() == "saved"
        c.close()
        return dict(documents=len(docs), commits=math.ceil(len(docs) / batch))
    qs = queries(data)
    start = now()
    c = handle(False)
    opened = now()
    replies = [c.search_ranked(qs[0], limit=10)]
    first = now()
    assert c.rank_status() == "loaded"
    # The process's high-water mark, in bytes on macOS and in KiB on Linux.
    unit = 1 if sys.platform == "darwin" else 1024
    rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * unit
    first_pass, repeat = [], []
    for q in qs[1:]:
        t = now()
        replies.append(c.search_ranked(q, limit=10))
        first_pass.append((now() - t) / 1e6)
    for i, q in enumerate(qs):
        t = now()
        reply = c.search_ranked(q, limit=10)
        repeat.append((now() - t) / 1e6)
        assert reply == replies[i]
    c.close()
    hits = [[(h["id"], h["score"]) for h in r["hits"]] for r in replies]
    return dict(
        queries=len(qs),
        open_ms=(opened - start) / 1e6,
        first_query_ms=(first - opened) / 1e6,
        open_first_ms=(first - start) / 1e6,
        first_pass_p50_ms=percentile(first_pass, 0.50),
        first_pass_p95_ms=percentile(first_pass, 0.95),
        repeat_p50_ms=percentile(repeat, 0.50),
        repeat_p95_ms=percentile(repeat, 0.95),
        rss_first_mib=rss / 2**20,
        hits_sha256=hashlib.sha256(json.dumps(hits).encode()).hexdigest(),
    )


def percentile(values, p):
    """Nearest rank."""
    return sorted(values)[math.ceil(p * len(values)) - 1]


def run(mode, arm, store, args, batch):
    command = [sys.executable, "-I", __file__, "--child", mode, arm, str(store), args.module, args.scifact, str(batch)]
    done = subprocess.run(command, stdout=subprocess.PIPE, text=True, check=True)
    return json.loads(done.stdout)


def measure(args, batch, scratch):
    stores = {arm: Path(scratch) / f"{arm}-{batch}" for arm in ARMS}
    for arm in ARMS:
        stores[arm].mkdir()
        written = run("write", arm, stores[arm], args, batch)
    readings = []
    for n in range(args.processes):
        for arm in ARMS if n % 2 == 0 else ARMS[::-1]:
            readings.append(dict(batch=batch, commits=written["commits"], arm=arm, process=n + 1,
                                 **run("read", arm, stores[arm], args, batch)))
    return written, readings


def summarize(readings):
    out = {}
    for arm in ARMS:
        mine = [r for r in readings if r["arm"] == arm]
        times = [r["open_first_ms"] for r in mine]
        out[arm] = dict(
            processes=len(mine),
            open_first_ms_p50=statistics.median(times),
            open_first_ms_p95=percentile(times, 0.95),
            open_first_ms_max=max(times),
            under_15_ms=sum(t < LIMIT_MS for t in times),
            **{
                k: statistics.median(r[k] for r in mine)
                for k in ("open_ms", "first_query_ms", "first_pass_p50_ms", "first_pass_p95_ms",
                          "repeat_p50_ms", "repeat_p95_ms", "rss_first_mib")
            },
        )
    return out


def sh(*command, cwd=None):
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, cwd=cwd)
    return done.stdout.strip()


ROOT = Path(__file__).resolve().parents[2]


def build(into):
    """Builds the Python module of this checkout into `into` and says what was built from what."""
    changed = sh("git", "-C", str(ROOT), "status", "--porcelain", "--", "rust", "benchmarks/ranked")
    if changed:
        sys.exit(f"the checkout has changes, so no commit names what would be measured:\n{changed}")
    commit = sh("git", "-C", str(ROOT), "rev-parse", "HEAD")
    # From rust/, as cargo is run: rust-toolchain.toml there picks the compiler.
    rustc = sh("rustc", "--version", cwd=ROOT / "rust")
    if not commit or not rustc:
        sys.exit("run this in a git checkout with rustc on PATH: the result must name its commit and compiler")
    command = ["cargo", "build", "--locked", "--profile", "addon", "--features", "sdk18", "-p", "dostoevsky-py",
               "--message-format=json-render-diagnostics"]
    done = subprocess.run(command, cwd=ROOT / "rust", stdout=subprocess.PIPE, text=True, check=True)
    built = [
        f
        for message in map(json.loads, done.stdout.splitlines())
        if message.get("reason") == "compiler-artifact" and "dostoevsky-py" in message["package_id"] and "custom-build" not in message["target"]["kind"]
        for f in message["filenames"]
        if f.endswith((".so", ".dylib"))
    ]
    if len(built) != 1:
        sys.exit(f"cargo reported {len(built)} libraries for the module: {built}")
    into.mkdir()
    module = into / "pydostoevsky.abi3.so"
    shutil.copyfile(built[0], module)
    return commit, dict(
        sha256=hashlib.sha256(module.read_bytes()).hexdigest(),
        command=" ".join(command[:-1]),
        rustc=rustc,
        cflags=os.environ.get("CFLAGS"),
        rustflags=os.environ.get("RUSTFLAGS"),
    )


def cpu_name():
    return sh("sysctl", "-n", "machdep.cpu.brand_string") if sys.platform == "darwin" else platform.processor()


def prebuilt(directory):
    """The module and the record `--build-only` left in `directory`, for a machine that only measures."""
    record = json.loads((directory / "build.json").read_text())
    found = hashlib.sha256((directory / "module" / "pydostoevsky.abi3.so").read_bytes()).hexdigest()
    if found != record["module"]["sha256"]:
        sys.exit(f"the module is not the one build.json names: {found}")
    return record["commit"], record["module"]


def main():
    if sys.argv[1:2] == ["--child"]:
        mode, arm, store, module, data, batch = sys.argv[2:]
        print(json.dumps(child(mode, arm, store, module, data, int(batch))))
        return
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--scifact", help="the BEIR SciFact directory")
    p.add_argument("--out", help="a new directory for the results")
    where = p.add_mutually_exclusive_group()
    where.add_argument("--build-only", metavar="DIR", help="build the module into a new directory and measure nothing")
    where.add_argument("--prebuilt", metavar="DIR", help="measure the module --build-only left in DIR")
    p.add_argument("--processes", type=int, default=24, help="readings per arm")
    p.add_argument("--batches", default="50", help="documents per commit; several, comma separated, for a sweep")
    args = p.parse_args()
    if args.build_only:
        into = Path(args.build_only).resolve()
        into.mkdir(parents=True)
        commit, module = build(into / "module")
        record = dict(commit=commit, module=dict(module, built_on=cpu_name()))
        (into / "build.json").write_text(json.dumps(record, indent=2) + "\n")
        return
    if not args.scifact or not args.out:
        p.error("--scifact and --out are needed to measure")
    args.scifact = str(Path(args.scifact).resolve())
    out = Path(args.out)
    out.mkdir(parents=True)
    results, readings = [], []
    with tempfile.TemporaryDirectory() as scratch:
        if args.prebuilt:
            directory = Path(args.prebuilt).resolve()
            args.module = str(directory / "module")
            commit, module = prebuilt(directory)
        else:
            args.module = str(Path(scratch) / "module")
            commit, module = build(Path(args.module))
        load_before = os.getloadavg()
        for batch in (int(b) for b in args.batches.split(",")):
            written, got = measure(args, batch, scratch)
            results.append(dict(batch=batch, **written, arms=summarize(got)))
            readings += got
            print(f"batch {batch}: done", file=sys.stderr)
    hashes = {r["hits_sha256"] for r in readings}
    if len(hashes) != 1:
        sys.exit(f"the readings do not agree on the hits: {sorted(hashes)}")
    with (out / "readings.csv").open("w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(readings[0]))
        w.writeheader()
        w.writerows(readings)
    data = Path(args.scifact)
    summary = dict(
        commit=commit,
        module=module,
        date=time.strftime("%Y-%m-%d", time.gmtime()),
        venue=dict(system=platform.system(), release=platform.release(), machine=platform.machine(), cpu=cpu_name(),
                   python=platform.python_version(), load_before=load_before, load_after=os.getloadavg()),
        dataset={
            name: hashlib.sha256((data / name).read_bytes()).hexdigest()
            for name in ("corpus.jsonl", "queries.jsonl", "qrels/test.tsv")
        },
        hits_sha256=hashes.pop(),
        results=results,
    )
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary["results"], indent=2))


if __name__ == "__main__":
    main()
