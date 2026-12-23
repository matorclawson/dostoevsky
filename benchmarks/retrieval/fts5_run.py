#!/usr/bin/env python3
"""Write a TREC run file from SQLite FTS5 BM25, the comparator for make_run.py (draft, small-corpus tested only).

Usage: fts5_run.py --docs DIR --queries queries.tsv --out run.trec --db PATH [--limit 1000] [--tag NAME]
DIR holds one DOCID.txt per document (the output of docs.py). PATH must be on the data disk, not tmpfs.
FTS5's bm25() uses k1 = 1.2 and b = 0.75 and cannot be changed, which matches the parameters of the dostoevsky-mem run.
Queries use the same term split as make_run.py (`terms`), joined with OR, so a document matches on any term, as
`--rank bm25` does. Differences that remain and must go in the result's notes: FTS5's `unicode61` tokenizer
(diacritics removed, no stemming, no compound sub-tokens) against dostoevsky-memory's own tokenizer and stemmer,
and FTS5's bm25() score is negative (lower is better), so the run file writes its negation."""
import argparse
import os
import sqlite3
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from make_run import terms  # noqa: E402


def build(db, docs, tokenizer):
    if os.path.exists(db):
        raise SystemExit(f"{db} exists; use a new path")
    c = sqlite3.connect(db)
    c.execute("PRAGMA journal_mode=WAL")
    c.execute("PRAGMA synchronous=FULL")
    # tokenizer is restricted to two literal values by argparse choices, so formatting it in is safe
    c.execute("CREATE VIRTUAL TABLE d USING fts5(docid UNINDEXED, body, tokenize='" + tokenizer + "')")
    n = 0
    names = sorted(f for f in os.listdir(docs) if f.endswith(".txt"))
    for f in names:
        with open(os.path.join(docs, f), encoding="utf-8") as fh:
            c.execute("INSERT INTO d(docid, body) VALUES (?, ?)", (f[:-4], fh.read()))
        n += 1
        if n % 5000 == 0:
            c.commit()
    c.commit()
    c.execute("INSERT INTO d(d) VALUES ('optimize')")
    c.commit()
    return c, n


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--docs", required=True)
    ap.add_argument("--queries", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--db", required=True)
    ap.add_argument("--limit", type=int, default=1000)
    ap.add_argument("--tokenizer", default="unicode61", choices=["unicode61", "porter unicode61"],
                    help="unicode61 is the plain row; 'porter unicode61' adds Porter stemming, the analyser Lucene used in the existing result")
    ap.add_argument("--tag", default=None, help="default: sqlite-fts5-bm25, or sqlite-fts5-porter-bm25 with the porter tokenizer")
    a = ap.parse_args()
    a.tag = a.tag or ("sqlite-fts5-porter-bm25" if "porter" in a.tokenizer else "sqlite-fts5-bm25")
    t0 = time.monotonic()
    c, n = build(a.db, a.docs, a.tokenizer)
    print(f"indexed {n} documents in {time.monotonic() - t0:.1f} s, sqlite {sqlite3.sqlite_version}", file=sys.stderr)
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
            match = " OR ".join('"' + t.replace('"', '""') + '"' for t in ts)
            rows = c.execute("SELECT docid, bm25(d) FROM d WHERE d MATCH ? ORDER BY bm25(d) LIMIT ?", (match, a.limit)).fetchall()
            for rank, (docid, score) in enumerate(rows, 1):
                out.write(f"{qid} Q0 {docid} {rank} {-score!r} {a.tag}\n")  # full precision: rounding ties small scores


if __name__ == "__main__":
    main()
