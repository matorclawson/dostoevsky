#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run from a fresh ZEO_ROOT/jobs directory with the exact source archive under source/.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" CARGO_HOME="$root/cache/cargo" RUSTUP_HOME="$root/cache/rustup" CARGO_TARGET_DIR="$PWD/target" PYTHONDONTWRITEBYTECODE=1
export PATH="$root/bin:$PATH"
cd source/rust
cargo --version > ../../toolchain.txt
rustc --version >> ../../toolchain.txt
cargo build --locked -p dostoevsky-cli --bin dostoevsky > ../../build.log 2>&1
cd ../..
binary="$PWD/target/debug/dostoevsky"
shasum -a 256 "$binary" > binary.sha256
printf 'doc-a\ndoc-b\ndoc-c\n' > documents.txt
printf '%s\n' '{"id":"doc-a","title":"Alpha","text":"First document."}' '{"id":"doc-b","title":"Beta","text":"Second document."}' '{"id":"doc-c","title":"Gamma","text":"Third document."}' > corpus.jsonl
adapter=source/benchmarks/retrieval-comparison/dost_ingest.py
python3 "$adapter" prepare --corpus corpus.jsonl --documents documents.txt --out prepared
"$binary" mem put-many --manifest prepared/manifest.tsv --store "$PWD/store" > ingest.json
python3 "$adapter" verify --corpus corpus.jsonl --documents documents.txt --mapping prepared/mapping.tsv --bin "$binary" --store "$PWD/store" --out verification.json
printf 'q-a\tdocument\nq-b\tdocument\n' > queries.tsv
printf 'q-a\tdoc-a\t1\nq-b\tdoc-b\t1\n' > qrels.tsv
python3 source/benchmarks/retrieval-comparison/dost_queries.py --bin "$binary" --store "$PWD/store" --queries queries.tsv --limit 3 --out query-receipt.jsonl
python3 source/benchmarks/retrieval-comparison/dost_to_run.py --receipt query-receipt.jsonl --mapping prepared/mapping.tsv --documents documents.txt --queries queries.tsv --out run.tsv
python3 source/benchmarks/retrieval-comparison/score_run.py --documents documents.txt --queries queries.tsv --qrels qrels.tsv --run run.tsv --out score.json
python3 -c 'import json; from pathlib import Path; score=json.loads(Path("score.json").read_text()); assert score["query_count"]==2 and score["mean"]["recall@5"]==1.0, score'
df -g "$root" > disk-after.txt
echo 'Dostoevsky ingest and query smoke passed'
