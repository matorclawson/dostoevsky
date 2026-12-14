#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1 ANONYMIZED_TELEMETRY=False
 data="$root/jobs/dostoevsky-benchmarks-scifact-20261213-01/canonical"
vectors="$root/jobs/dostoevsky-benchmarks-scifact-vectors-20261213-01/vectors"
venv="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv"
qarchive="$root/jobs/dostoevsky-benchmarks-qdrant-smoke-20261213-0638/qdrant.tar.gz"
cat <<CHECK | shasum -a 256 -c -
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  $data/documents.txt
d7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb  $data/queries.tsv
b0d1ab877793c173b86f2a48377de2a60ba572d22de4776839511a7952414178  $vectors/document-vectors.jsonl
fce53eee53f4dbe75750e1efd09a67de88e63755c093ed4db131e2147938a1ce  $vectors/query-vectors.jsonl
aa68b0cfeb32a042b12af06de72f30c550e3407c851156693b0edd64b9db9729  $qarchive
e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a  $venv/lib/python3.12/site-packages/chromadb_rust_bindings/chromadb_rust_bindings.abi3.so
CHECK
for port in 16333 16334 18000; do
  if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null; then echo "port $port in use" >&2; exit 1; fi
done
# Monitor disk and terminate the locked run if its floor is crossed.
main_pid=$$
(while kill -0 "$main_pid" 2>/dev/null; do free=$(free_kib); printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log; if test "$free" -lt 52428800; then kill -TERM "$main_pid"; exit 1; fi; sleep 5; done) &
monitor=$!
server=''
cleanup() { test -z "$server" || kill "$server" 2>/dev/null || true; kill "$monitor" 2>/dev/null || true; wait 2>/dev/null || true; }
trap cleanup EXIT
mkdir qdrant
(cd qdrant && tar -xzf "$qarchive")
export QDRANT__SERVICE__HOST=127.0.0.1 QDRANT__SERVICE__HTTP_PORT=16333 QDRANT__SERVICE__GRPC_PORT=16334 QDRANT__TELEMETRY_DISABLED=true
(cd qdrant && exec ./qdrant) > qdrant.log 2>&1 & server=$!
for i in {1..60}; do if curl -fsS http://127.0.0.1:16333/ > qdrant-server.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
"$venv/bin/python" qdrant_ingest.py --documents "$data/documents.txt" --document-vectors "$vectors/document-vectors.jsonl" --collection scifact_benchmarks --port 16333 --receipt qdrant-receipt.json
kill "$server"; wait "$server" || true; server=''
"$venv/bin/chroma" run --path "$PWD/chroma-db" --host 127.0.0.1 --port 18000 > chroma.log 2>&1 & server=$!
for i in {1..60}; do if curl -fsS http://127.0.0.1:18000/api/v2/heartbeat > chroma-heartbeat.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
"$venv/bin/python" chroma_embedded.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --document-vectors "$vectors/document-vectors.jsonl" --query-vectors "$vectors/query-vectors.jsonl" --host 127.0.0.1 --port 18000 --collection scifact_benchmarks --k 100 --out chroma-run.tsv --receipt chroma-receipt.json
shasum -a 256 qdrant-receipt.json chroma-receipt.json chroma-run.tsv > receipts.sha256
df -g "$root" > disk-after.txt
