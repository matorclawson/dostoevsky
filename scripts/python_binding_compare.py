#!/usr/bin/env python3
"""Compares the Python binding of the Rust engine with the Go engine: the same requests, the replies and the files.

    python3 scripts/python_binding_compare.py --go-driver PATH/TO/dost-conform --module-dir DIR [--receipt FILE]

DIR holds the module `dostoevsky_engine` built with the `seam` feature. The binding is driven by a conformance driver
written in Python (rust/crates/dostoevsky-py/tests/driver.py), so both sides speak the lines of
cmd/dost-conform/README.md. Linux, Python 3.10 or later, standard library only. `make python-binding-test` runs it.

Two parts, each in the legacy and in the segmented format:

  traces  scripts/differential.py, unchanged, runs the stock traces named in TRACES against both. The binding has no
          call for retention, so the requests named in LEFT_OUT are taken out of a trace first, for both engines
          alike; the number taken out is printed. Every reply line must be the same bytes but for the text of an
          error's message, and the two directory trees must be the same bytes.
  swap    both write a store from the same requests; then each opens the store the other wrote, reads all of it,
          finds the committed position and state, and writes more; then each opens its own again, which by now both
          have written. After each round the replies and the trees must be the same bytes.

Exit status: 0 the same, 1 different, 2 anything else.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import differential  # noqa: E402  (the runner's own drivers, trees and comparison)

DRIVER = os.path.join(HERE, "..", "rust", "crates", "dostoevsky-py", "tests", "driver.py")
TRACES = ("publish-read-commit", "node-edges")
LEFT_OUT = ("retain",)

TOPICS = {"events": 1, "orders": 3}
OPEN = {"op": "open", "topics": TOPICS}
READ_ALL = [{"op": "read_batch", "topic": topic, "partition": number, "offset": 0, "records": 1000, "bytes": 1048576}
            for topic, count in sorted(TOPICS.items()) for number in range(count)]
POSITIONS = [{"op": "position", "topic": topic, "partition": number, "group": group}
             for topic, count in sorted(TOPICS.items()) for number in range(count) for group in ("g", "h")]
# Three rounds. The first is written by each engine in its own directory; the second by the other engine, in the
# directory the first left; the third by the first engine again.
ROUNDS = (
    [OPEN,
     {"op": "publish", "value": "first"},
     {"op": "publish", "value": "second", "key": "k1", "id": "id-1"},
     {"op": "publish", "topic": "orders", "value": "order <1> & é", "key": "customer-7", "id": "order-1"},
     {"op": "publish", "topic": "orders", "value": "", "key": "customer-8"},
     {"op": "publish", "topic": "orders", "key": "customer-9"},
     {"op": "publish_batch", "items": [{"value": "b1", "id": "batch-1"}, {"topic": "orders", "value": "b2", "key": "customer-7"}, {"value": "b3"}]},
     {"op": "commit_batch", "group": "g", "offset": 0, "next": 2, "state": "two"},
     {"op": "commit_batch", "topic": "orders", "partition": 1, "group": "h", "offset": 0, "next": 1, "state": ""},
     {"op": "commit_batch", "topic": "orders", "partition": 2, "group": "h", "offset": 0, "next": 1, "state": ""},
     {"op": "commit_batch", "topic": "orders", "partition": 0, "group": "h", "offset": 0, "next": 1, "state": ""}]
    + POSITIONS + READ_ALL + [{"op": "close"}],
    [OPEN] + POSITIONS + READ_ALL + [
        {"op": "publish", "value": "second", "key": "k1", "id": "id-1"},
        {"op": "publish", "value": "not the second", "key": "k1", "id": "id-1"},
        {"op": "publish", "value": "written by the other", "id": "id-2"},
        {"op": "publish_batch", "items": [{"value": "b1", "id": "batch-1"}, {"topic": "orders", "value": "b4", "key": "customer-8", "id": "batch-4"}]},
        {"op": "commit_batch", "group": "g", "offset": 2, "next": 5, "state": "five"},
        {"op": "commit_batch", "group": "g", "offset": 0, "next": 1, "state": "stale"},
        {"op": "read", "offset": 4},
        {"op": "read", "offset": 99},
        {"op": "verify", "only": "segmented"}]
    + POSITIONS + READ_ALL + [{"op": "close"}],
    [OPEN] + POSITIONS + READ_ALL + [
        {"op": "publish", "value": "written by the first again", "id": "id-2"},
        {"op": "publish", "value": "written by the other", "id": "id-2"},
        {"op": "publish", "value": "last", "id": "id-3"},
        {"op": "commit_batch", "group": "g", "offset": 5, "next": 6, "state": ""}]
    + POSITIONS + READ_ALL + [{"op": "close"}],
)


def stop(message):
    print(message, file=sys.stderr)
    sys.exit(2)


def filtered_traces(into):
    """The stock traces without the requests the binding has no call for. Returns what was taken out, by trace."""
    taken = {}
    for name in TRACES:
        with open(os.path.join(differential.TRACES, name + ".json"), encoding="utf-8") as f:
            trace = json.load(f)
        kept = [q for q in trace["requests"] if q["op"] not in LEFT_OUT]
        taken[name] = (len(trace["requests"]) - len(kept), len(trace["requests"]))
        trace["requests"] = kept
        with open(os.path.join(into, name + ".json"), "w", encoding="utf-8") as f:
            json.dump(trace, f)
    return taken


def swap(engines, fmt, deadline):
    """Runs the rounds, the engines changing directories between them. Returns the differences and the counts."""
    differences, counts = [], []
    with tempfile.TemporaryDirectory(prefix="binding-swap-") as top:
        roots = [os.path.join(top, name) for name in ("x", "y")]
        for root in roots:
            os.mkdir(root)
        for number, steps in enumerate(ROUNDS):
            requests, loose, deaths = differential.requests_of({"requests": steps}, fmt)
            # In the second round each engine has the directory the other wrote in the first.
            order = roots if number != 1 else roots[::-1]
            inputs = dict(differential.INPUTS, start=differential.INPUTS["start"] + number * differential.RESTART)
            results = []
            for (name, binary), root in zip(engines, order):
                replies = differential.run(name, binary, requests, root, inputs, loose, deadline, deaths)
                results.append((name, replies, differential.tree(root)))
            found, count = differential.compare(results[0], results[1], requests, loose)
            differences += ["round %d: %s" % (number, line) for line in found]
            counts.append(dict(count, round=number))
    return differences, counts


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--go-driver", required=True, help="cmd/dost-conform, built")
    parser.add_argument("--module-dir", required=True, help="the directory of the module dostoevsky_engine, built with the seam feature")
    parser.add_argument("--deadline", type=float, default=differential.DEADLINE, help="seconds a driver has for each reply (default %(default)s)")
    parser.add_argument("--receipt", help="write the counts of every comparison to this file, as JSON")
    args = parser.parse_args()
    if not sys.platform.startswith("linux"):
        stop("this comparison runs on Linux, as scripts/differential.py does")
    module_dir = os.path.abspath(args.module_dir)
    os.environ["PYTHONPATH"] = module_dir
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    probe = subprocess.run([sys.executable, "-c", "import dostoevsky_engine; dostoevsky_engine._seam; print(dostoevsky_engine.__file__)"],
                           capture_output=True, text=True)
    if probe.returncode != 0:
        stop("no module dostoevsky_engine with the seam in %s: %s" % (module_dir, probe.stderr.strip().splitlines()[-1:]))
    if os.path.dirname(os.path.abspath(probe.stdout.strip())) != module_dir:
        stop("the module that was imported is not the one in %s: %s" % (module_dir, probe.stdout.strip()))
    driver = os.path.abspath(DRIVER)
    engines = [("go", os.path.abspath(args.go_driver)), ("python", driver)]
    for name, binary in engines:
        if not os.access(binary, os.X_OK) or os.path.isdir(binary):
            stop("the %s driver is not a program that can be run: %s" % (name, binary))
    receipt = {"traces": [], "taken_out": {}, "swap": []}
    with tempfile.TemporaryDirectory(prefix="binding-traces-") as traces:
        taken = filtered_traces(traces)
        for name, (out, of) in taken.items():
            receipt["taken_out"][name] = {"requests": of, "taken_out": out, "ops": list(LEFT_OUT)}
            print("trace %s: %d of its %d requests taken out for both engines (%s)" % (name, out, of, ", ".join(LEFT_OUT)), flush=True)
        counts = os.path.join(traces, "receipt")
        runner = subprocess.run([sys.executable, os.path.join(HERE, "differential.py"), "--traces", traces, "--receipt", counts,
                                 "--deadline", str(args.deadline)] + [a for name, binary in engines for a in ("--engine", "%s=%s" % (name, binary))])
        status = runner.returncode
        if status == 0:
            with open(counts) as f:
                receipt["traces"] = json.load(f)
            if len(receipt["traces"]) != 2 * len(TRACES):
                stop("the runner made %d comparisons, and %d were wanted" % (len(receipt["traces"]), 2 * len(TRACES)))
    if status not in (0, 1):
        stop("the runner could not compare the traces: status %s" % status)
    for fmt in ("legacy", "segmented"):
        try:
            differences, counts = swap(engines, fmt, args.deadline)
        except differential.Broken as e:
            stop("BROKEN  swap [%s]: %s" % (fmt, e))
        receipt["swap"].append({"format": fmt, "rounds": counts, "differences": len(differences)})
        if differences:
            status = 1
            print("DIFFER  swap [%s]: python against go, %d differences" % (fmt, len(differences)))
            for line in differences[:12]:
                print("        " + line)
        else:
            print("same    swap [%s]: python against go: %d rounds, %s replies (%s identical as bytes), %d files, %d bytes at the end" % (
                fmt, len(counts), "+".join(str(c["requests"]) for c in counts), "+".join(str(c["replies_identical_bytes"]) for c in counts),
                counts[-1]["files"], counts[-1]["file_bytes"]))
    if args.receipt:
        with open(args.receipt, "w") as f:
            json.dump(receipt, f, indent=1)
            f.write("\n")
    print("python binding against go: %s" % ("the same" if status == 0 else "DIFFERENT"))
    sys.exit(status)


if __name__ == "__main__":
    main()
