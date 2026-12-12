#!/usr/bin/env python3
"""Write a TREC run file from `dostoevsky mem search --rank bm25`.

Usage: make_run.py --bin dostoevsky --store DIR --queries queries.tsv --out run.trec [--limit 1000] [--tag NAME]
queries.tsv is one "qid<TAB>query text" per line. Each document is stored under the key bcp/docs/DOCID.
Query words are split the way dostoevsky-memory's tokenizer splits documents and passed as written, each word once;
words over 64 bytes are dropped. The engine folds case and derives compound parts and suffix-folded stems itself."""
import argparse
import json
import re
import subprocess
import sys
import time

SEP = re.compile(r"[^0-9A-Za-z_\u0080-\u009f¡-῿⁰-\U0010ffff]+")


def terms(text):
    out = []
    seen = set()
    for t in SEP.split(text):
        if not t:
            continue
        if len(t.encode("utf-8")) > 64 or t in seen:
            continue
        seen.add(t)
        out.append(t)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default="dostoevsky")
    ap.add_argument("--store", required=True)
    ap.add_argument("--queries", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--limit", type=int, default=1000)
    ap.add_argument("--tag", default="dostoevsky-mem-bm25")
    a = ap.parse_args()
    short = 0
    started = time.monotonic()
    done = 0
    with open(a.queries, encoding="utf-8") as q, open(a.out, "w", encoding="utf-8") as out:
        for line in q:
            line = line.rstrip("\n")
            if not line:
                continue
            qid, _, text = line.partition("\t")
            ts = terms(text)
            if not ts:
                print(f"query {qid}: no terms", file=sys.stderr)
                continue
            # one process per query; the terms follow `search` and the flags come after them, as in USAGE
            cmd = [a.bin, "mem", "search", *ts, "--rank", "bm25", "--limit", str(a.limit), "--store", a.store, "--format", "json"]
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
            if r.returncode != 0:
                print(f"query {qid}: exit {r.returncode}: {r.stderr[:200]}", file=sys.stderr)
                sys.exit(1)
            rows = json.loads(r.stdout)["results"]
            if len(rows) < a.limit:
                short += 1
            done += 1
            if done % 50 == 0:
                print(f"{done} queries, {time.monotonic() - started:.0f} s", file=sys.stderr, flush=True)
            for rank, h in enumerate(rows, 1):
                out.write(f"{qid} Q0 {h['key'].rsplit('/', 1)[1]} {rank} {float(h['score']):.6f} {a.tag}\n")
    print(f"done; queries with fewer than {a.limit} hits: {short}", file=sys.stderr)


if __name__ == "__main__":
    main()
