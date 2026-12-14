#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run only under dt host-lock, from a fresh directory under ENG-UK ZEO_ROOT/jobs.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp"
url=https://github.com/qdrant/qdrant/releases/download/v1.20.3/qdrant-aarch64-apple-darwin.tar.gz
curl -fL --retry 2 "$url" -o qdrant.tar.gz
echo 'aa68b0cfeb32a042b12af06de72f30c550e3407c851156693b0edd64b9db9729  qdrant.tar.gz' | shasum -a 256 -c -
tar -xzf qdrant.tar.gz
printf 'doc-a\ndoc-b\ndoc-c\n' > documents.txt
printf 'q-a\tfirst\nq-b\tsecond\n' > queries.tsv
printf '%s\n' '{"id":"doc-a","vector":[1,0]}' '{"id":"doc-b","vector":[0,1]}' '{"id":"doc-c","vector":[-1,0]}' > docs.jsonl
printf '%s\n' '{"id":"q-a","vector":[1,0]}' '{"id":"q-b","vector":[0,1]}' > queries.jsonl
export QDRANT__SERVICE__HOST=127.0.0.1 QDRANT__SERVICE__HTTP_PORT=16333 QDRANT__SERVICE__GRPC_PORT=16334 QDRANT__TELEMETRY_DISABLED=true
if lsof -nP -iTCP:16333 -sTCP:LISTEN >/dev/null || lsof -nP -iTCP:16334 -sTCP:LISTEN >/dev/null; then
  echo 'smoke ports already in use' >&2; exit 1
fi
./qdrant > server.log 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
for i in {1..60}; do
  if curl -fsS http://127.0.0.1:16333/ > server.json 2>/dev/null && kill -0 "$pid" 2>/dev/null; then break; fi
  kill -0 "$pid" 2>/dev/null || { echo 'server exited' >&2; exit 1; }
  sleep 1
done
python3 qdrant_ingest.py --documents documents.txt --document-vectors docs.jsonl --collection smoke_benchmarks --port 16333 --batch-size 2 --receipt ingest.json
python3 qdrant_queries.py --documents documents.txt --queries queries.tsv --query-vectors queries.jsonl --collection smoke_benchmarks --port 16333 --k 2 --out run.tsv --receipt queries-receipt.json
python3 -c 'from pathlib import Path; rows=Path("run.tsv").read_text().splitlines(); assert len(rows)==4 and rows[0].split("\t")[:2]==["q-a","doc-a"] and rows[2].split("\t")[:2]==["q-b","doc-b"], rows'
df -g "$root" > disk-after.txt
echo 'Qdrant smoke passed'
