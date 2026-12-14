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
start_server() {
  "$venv/bin/chroma" run --path "$PWD/chroma-db" --host 127.0.0.1 --port 18000 > "$1" 2>&1 & server=$!
  for i in {1..60}; do if curl -fsS http://127.0.0.1:18000/api/v2/heartbeat >/dev/null 2>&1; then return; fi; kill -0 "$server"; sleep 1; done
  return 1
}
stop_server() {
  kill "$server"
  if wait "$server"; then status=0; else status=$?; fi
  server=''
  printf '%s\n' "$status" > "$1"
  case "$status" in 0|143) ;; *) return 1;; esac
}
for ef in 50 100 200; do
  start_server "set-server-$ef.log"
  "$venv/bin/python" chroma_effort_config.py --host 127.0.0.1 --port 18000 --collection scifact_benchmarks --ef-search "$ef" --set --receipt "set-$ef.json"
  stop_server "set-exit-$ef.txt"
  start_server "query-server-$ef.log"
  "$venv/bin/python" chroma_effort_config.py --host 127.0.0.1 --port 18000 --collection scifact_benchmarks --ef-search "$ef" --receipt "check-$ef.json"
  "$venv/bin/python" chroma_queries.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --query-vectors "$vectors/query-vectors.jsonl" --collection scifact_benchmarks --host 127.0.0.1 --port 18000 --k 100 --expect-ef-search "$ef" --out "run-$ef.tsv" --receipt "query-$ef.json"
  stop_server "query-exit-$ef.txt"
done
shasum -a 256 set-*.json check-*.json query-*.json run-*.tsv > receipts.sha256
df -g "$root" > disk-after.txt
