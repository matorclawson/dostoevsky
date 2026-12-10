#!/usr/bin/env python3
"""Reads the log of benchmarks/cutover/run.sh and applies the rules of benchmarks/cutover/RULES.md.

  verdict.py LOG [--rounds 5]

Prints every trial, the medians, the comparisons the rules name and the verdict. Standard library only.
Exit status: 0 the Rust engine passes, 1 it does not (the gap is printed), 2 the log has no verdict (a trial
failed or is missing, or a line cannot be read).
"""
import argparse
import statistics
import sys

POINTS = (1, 32)
NUMBERS = ("rate", "p50_us", "p95_us", "p99_us", "p999_us", "boot_KiB", "peak_KiB", "rss_KiB",
           "restart_verified_per_trial")


def read(path):
    """{(engine, round, workers): {field: number}}, and the lines that are failures or cannot be read."""
    trials, bad = {}, []
    with open(path, encoding="utf-8") as log:
        for raw in log:
            line = raw.strip()
            if not line:
                continue
            if not line.startswith("engine=") or " FAILED" in line:
                bad.append(line)
                continue
            try:
                fields = dict(item.split("=", 1) for item in line.split())
                key = (fields["engine"], int(fields["round"]), int(fields["workers"]))
                row = {name: float(fields[name]) for name in NUMBERS}
                row["count"] = int(fields["count"])
            except (KeyError, ValueError):
                bad.append(line)
                continue
            if key in trials:
                bad.append("twice: " + line)
                continue
            trials[key] = row
    return trials, bad


def missing(trials, engines, rounds):
    return [(e, r, w) for e in engines for r in range(1, rounds + 1) for w in POINTS if (e, r, w) not in trials]


def column(trials, engine, workers, rounds, field):
    return [trials[(engine, r, workers)][field] for r in range(1, rounds + 1)]


def table(trials, engines, rounds):
    print("| Producers | Engine | Round | Records/s | p50 ms | p95 ms | p99 ms | p99.9 ms | Ready MiB | Peak MiB "
          "| After MiB | Verified after kill |")
    print("|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for w in POINTS:
        for r in range(1, rounds + 1):
            for e in engines:
                t = trials[(e, r, w)]
                print("| %d | %s | %d | %.1f | %.2f | %.2f | %.2f | %.2f | %.1f | %.1f | %.1f | %d |" % (
                    w, e, r, t["rate"], t["p50_us"] / 1000, t["p95_us"] / 1000, t["p99_us"] / 1000,
                    t["p999_us"] / 1000, t["boot_KiB"] / 1024, t["peak_KiB"] / 1024, t["rss_KiB"] / 1024,
                    t["restart_verified_per_trial"]))
    print()
    print("| Producers | Engine | Records/s median [min, max] | p99 ms median [min, max] | Ready MiB median "
          "| Peak MiB median | After MiB median |")
    print("|---:|---|---|---|---:|---:|---:|")
    for w in POINTS:
        for e in engines:
            rate = column(trials, e, w, rounds, "rate")
            p99 = [v / 1000 for v in column(trials, e, w, rounds, "p99_us")]
            print("| %d | %s | %.1f [%.1f, %.1f] | %.2f [%.2f, %.2f] | %.1f | %.1f | %.1f |" % (
                w, e, statistics.median(rate), min(rate), max(rate), statistics.median(p99), min(p99), max(p99),
                statistics.median(column(trials, e, w, rounds, "boot_KiB")) / 1024,
                statistics.median(column(trials, e, w, rounds, "peak_KiB")) / 1024,
                statistics.median(column(trials, e, w, rounds, "rss_KiB")) / 1024))
    print()


def compare(trials, base, cand, rounds):
    """Prints the comparisons of rules 1 and 2 of cand against base. Returns (throughput held, p99 held)."""
    throughput = latency = True
    for w in POINTS:
        b = column(trials, base, w, rounds, "rate")
        c = column(trials, cand, w, rounds, "rate")
        ratios = [y / x for x, y in zip(b, c)]
        held = sum(1 for x in ratios if x >= 1)
        worst = min(range(rounds), key=lambda i: ratios[i])
        print("%d producers, records/s, %s against %s: %d of %d rounds at least equal; ratio of medians %.3f; "
              "worst round %d at %.3f; by round %s" % (
                  w, cand, base, held, rounds, statistics.median(c) / statistics.median(b), worst + 1,
                  ratios[worst], " ".join("%.3f" % x for x in ratios)))
        print("%d producers, the stricter reading (does not decide): slowest %s %.1f, fastest %s %.1f: %s" % (
            w, cand, min(c), base, max(b), "apart" if min(c) >= max(b) else "they overlap"))
        if held != rounds:
            throughput = False
        bp = statistics.median(column(trials, base, w, rounds, "p99_us")) / 1000
        cp = statistics.median(column(trials, cand, w, rounds, "p99_us")) / 1000
        print("%d producers, p99 median: %s %.2f ms, %s %.2f ms (ratio %.3f): %s" % (
            w, cand, cp, base, bp, cp / bp, "no worse" if cp <= bp else "worse"))
        if cp > bp:
            latency = False
    print()
    return throughput, latency


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("log")
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    trials, bad = read(args.log)
    for line in bad:
        print("NOT A RESULT: " + line)
    gone = missing(trials, ("go", "rust"), args.rounds)
    for key in gone:
        print("MISSING: engine=%s round=%d workers=%d" % key)
    if bad or gone:
        print("NO VERDICT: a trial failed or is missing; nothing is run again.")
        return 2
    print("## Go against Rust\n")
    table(trials, ("go", "rust"), args.rounds)
    throughput, latency = compare(trials, "go", "rust", args.rounds)
    control = ("go-a", "go-b")
    if not missing(trials, control, args.rounds):
        print("## Control: the Go server against itself (does not enter the verdict)\n")
        table(trials, control, args.rounds)
        compare(trials, *control, args.rounds)
    else:
        print("The control rounds are not in this log.\n")
    print("## Verdict\n")
    print("1. Throughput, Rust at least equal to Go in every round at 1 and 32 producers: %s"
          % ("holds" if throughput else "DOES NOT HOLD"))
    print("2. p99 median no worse than Go at 1 and 32 producers: %s" % ("holds" if latency else "DOES NOT HOLD"))
    print("3. Durability: every trial of both engines printed its line, which it does only after every record it "
          "acknowledged was read back after the kill: holds")
    if throughput and latency:
        print("\nPASS: the Rust engine meets the cutover rules on this run.")
        return 0
    print("\nNOT PASSED: a release does not call the Rust engine the default on this run. The gap is above.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
