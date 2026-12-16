#!/usr/bin/env python3
"""The corpus parquet files to one file per document, and the manifest for `dostoevsky mem put-many`.

Usage: docs.py PARQUET_DIR OUTDIR EXPECT   (needs pyarrow)

Writes OUTDIR/docs/<docid>.txt (the `text` column; a text over 1,000,000 bytes is cut at 1,000,000 bytes on a character
boundary, because the memory store refuses larger files; cut documents are listed in TRUNCATED.txt) and
OUTDIR/manifest.tsv, one line per document: id, sha256, file path, revision 1, repository path.
EXPECT is the number of unique documents the run must end with (100195)."""
import glob
import hashlib
import os
import sys

import pyarrow.parquet as pq

MAX = 1_000_000


def main():
    src, out, expect = sys.argv[1], sys.argv[2], int(sys.argv[3])
    os.makedirs(out + "/docs", exist_ok=True)
    seen = set()
    cut = 0
    with open(out + "/manifest.tsv", "w") as man, open(out + "/TRUNCATED.txt", "w") as tr:
        for f in sorted(glob.glob(src + "/*.parquet")):
            for batch in pq.ParquetFile(f).iter_batches(batch_size=512, columns=["docid", "text"]):
                for docid, text in zip(batch.column("docid").to_pylist(), batch.column("text").to_pylist()):
                    docid = str(docid)
                    if not docid.isalnum() or docid in seen:
                        raise SystemExit("bad or duplicate docid " + docid)
                    seen.add(docid)
                    b = (text or "").encode("utf-8")
                    if len(b) > MAX:
                        b = b[:MAX].decode("utf-8", "ignore").encode("utf-8")
                        cut += 1
                        tr.write(docid + "\n")
                    if not b:
                        b = b" "
                    path = "%s/docs/%s.txt" % (out, docid)
                    with open(path, "wb") as g:
                        g.write(b)
                    sha = hashlib.sha256(b).hexdigest()
                    man.write("bcp/docs/%s/r1/%s\t%s\t%s\t1\tdocs/%s.txt\n" % (docid, sha, sha, path, docid))
    print("documents", len(seen), "truncated", cut, file=sys.stderr)
    if len(seen) != expect:
        raise SystemExit("expected %d documents, wrote %d" % (expect, len(seen)))


if __name__ == "__main__":
    main()
