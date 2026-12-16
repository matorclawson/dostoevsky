#!/usr/bin/env python3
"""The documents docs.py wrote (already cut) as JSON lines for Anserini's JsonCollection, so that Lucene indexes
exactly the text dostoevsky-mem indexes.

Usage: jsonl.py DOCSDIR OUTDIR EXPECT  -> OUTDIR/part-NNN.jsonl (10,000 documents each)"""
import json
import os
import sys

docs, out, expect = sys.argv[1], sys.argv[2], int(sys.argv[3])
os.makedirs(out, exist_ok=True)
names = sorted(n for n in os.listdir(docs) if n.endswith(".txt"))
n = 0
for part in range(0, len(names), 10000):
    with open(os.path.join(out, "part-%03d.jsonl" % (part // 10000)), "w", encoding="utf-8") as f:
        for name in names[part:part + 10000]:
            with open(os.path.join(docs, name), encoding="utf-8") as g:
                f.write(json.dumps({"id": name[:-4], "contents": g.read()}) + "\n")
            n += 1
print("documents", n, file=sys.stderr)
if n != expect:
    raise SystemExit("expected %d documents, wrote %d" % (expect, n))
