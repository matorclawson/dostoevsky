#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK job.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1 ANONYMIZED_TELEMETRY=False
venv="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv"
previous="$root/jobs/dostoevsky-benchmarks-scifact-chroma-state-20261213-02"
"$root/bin/python3" environment_receipt.py --data-dir "$root" --lock-receipt "dt host-lock dostoevsky-chroma-query-resources; see launch log" --out environment.json
data="$root/jobs/dostoevsky-benchmarks-scifact-20261213-01/canonical"
vectors="$root/jobs/dostoevsky-benchmarks-scifact-vectors-20261213-01/vectors"
cat <<CHECK | shasum -a 256 -c -
c1094c52c9f1b394b2e438a48a972b20e013086fd2e9772714a06b66c16bac6a  $previous/disk-inventory.json
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  $data/documents.txt
d7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb  $data/queries.tsv
b0d1ab877793c173b86f2a48377de2a60ba572d22de4776839511a7952414178  $vectors/document-vectors.jsonl
fce53eee53f4dbe75750e1efd09a67de88e63755c093ed4db131e2147938a1ce  $vectors/query-vectors.jsonl
d116dd3db87eb3109db57df9638ff493f815b998cd65c77f043c45b13072c660  $root/jobs/dostoevsky-benchmarks-scifact-exact-20261213-01/exact.tsv
e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a  $venv/lib/python3.12/site-packages/chromadb_rust_bindings/chromadb_rust_bindings.abi3.so
CHECK
if lsof -nP -iTCP:18000 -sTCP:LISTEN >/dev/null; then echo 'port in use' >&2; exit 1; fi
main_pid=$$
(while kill -0 "$main_pid" 2>/dev/null; do free=$(free_kib); printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log; if test "$free" -lt 52428800; then kill -TERM "$main_pid"; exit 1; fi; sleep 5; done) & monitor=$!
server=''
cleanup() { test -z "$server" || kill "$server" 2>/dev/null || true; kill "$monitor" 2>/dev/null || true; wait 2>/dev/null || true; }
trap cleanup EXIT
cp -R "$previous/chroma-db" chroma-db
"$venv/bin/python" - "$previous/disk-inventory.json" <<'PY'
import hashlib, json, sys
from pathlib import Path
root = Path('chroma-db')
items = json.load(open(sys.argv[1]))['files']
expected = {item['path'] for item in items}
actual = {str(p.relative_to(root)) for p in root.rglob('*') if p.is_file()}
if actual != expected: raise ValueError('copied inventory differs')
for item in items:
    path = root / item['path']
    if path.stat().st_size != item['size'] or hashlib.sha256(path.read_bytes()).hexdigest() != item['sha256']:
        raise ValueError(f'copy hash differs: {path}')
print('copy matches prior stopped-store inventory')
PY
"$venv/bin/chroma" run --path "$PWD/chroma-db" --host 127.0.0.1 --port 18000 > server.log 2>&1 & server=$!
for i in {1..60}; do if curl -fsS http://127.0.0.1:18000/api/v2/heartbeat > heartbeat.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
"$venv/bin/python" chroma_restart_verify.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --document-vectors "$vectors/document-vectors.jsonl" --query-vectors "$vectors/query-vectors.jsonl" --out run.tsv --receipt receipt.json --readback-only
"$venv/bin/python" sample_query_resources.py --service-pid "$server" --samples resources.jsonl --receipt resources-receipt.json -- "$venv/bin/python" chroma_queries.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --query-vectors "$vectors/query-vectors.jsonl" --collection scifact_benchmarks --host 127.0.0.1 --port 18000 --k 100 --warmup-passes 1 --measured-passes 20 --all-results all-results.jsonl --out query-run.tsv --receipt query-receipt.json
"$venv/bin/python" summarize_query_resources.py --query-receipt query-receipt.json --sampler-receipt resources-receipt.json --samples resources.jsonl --out resources-summary.json
"$venv/bin/python" ann_recall.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --exact "$root/jobs/dostoevsky-benchmarks-scifact-exact-20261213-01/exact.tsv" --ann query-run.tsv --k 100 --out query-ann-100.json
kill "$server"
if wait "$server"; then server_status=0; else server_status=$?; fi
server=''
printf '%s\n' "$server_status" > server-exit.txt
case "$server_status" in 0|143) ;; *) echo 'unexpected server exit' >&2; exit 1;; esac
"$venv/bin/python" persistent_storage_receipt.py --root database "$PWD/chroma-db" --out storage-receipt.json
shasum -a 256 resources-summary.json all-results.jsonl environment.json receipt.json resources.jsonl resources-receipt.json query-run.tsv query-receipt.json query-ann-100.json storage-receipt.json server-exit.txt > receipts.sha256
df -g "$root" > disk-after.txt
