#!/bin/bash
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
df -g "$root" > disk-after.txt
echo 'Dostoevsky ingest smoke passed'
