#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Execute inside a fresh ENG-UK job under dt host-lock.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
venv="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv"
previous="$root/jobs/dostoevsky-benchmarks-scifact-indexed-20261213-04/qdrant"
data="$root/jobs/dostoevsky-benchmarks-scifact-20261213-01/canonical"
vectors="$root/jobs/dostoevsky-benchmarks-scifact-vectors-20261213-01/vectors"
lock_job=dostoevsky-benchmarks-qdrant-restart
server='' active='' monitor='' stage=preflight
cleanup() {
  status=$?
  trap - EXIT TERM INT HUP
  test -z "$active" || kill "$active" 2>/dev/null || true
  test -z "$server" || kill "$server" 2>/dev/null || true
  test -z "$monitor" || kill "$monitor" 2>/dev/null || true
  wait 2>/dev/null || true
  printf 'exit=%s\nstage=%s\n' "$status" "$stage" > job-status.txt
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT
trap 'exit 129' HUP
"$venv/bin/python" host_lock_receipt.py --job "$lock_job" --out lock-start.json
cat <<CHECK | shasum -a 256 -c -
f2b95d1c938433cb249685a2f194db5621bce953890e3e12643e24b31c56cb74  $previous/qdrant
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  $data/documents.txt
b0d1ab877793c173b86f2a48377de2a60ba572d22de4776839511a7952414178  $vectors/document-vectors.jsonl
CHECK
for port in 16343 16344; do
  if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null; then echo "port $port in use" >&2; exit 1; fi
done
main_pid=$$
(i=0; while kill -0 "$main_pid" 2>/dev/null; do
  if ! free=$(free_kib) || ! [[ "$free" =~ ^[0-9]+$ ]]; then echo disk-check > monitor-failure.txt; kill -TERM "$main_pid"; exit 1; fi
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log
  if test "$free" -lt 52428800; then echo floor > monitor-failure.txt; kill -TERM "$main_pid"; exit 1; fi
  i=$((i+1)); lock_file=$(printf 'lock-monitor-%06d.json' "$i")
  if ! "$venv/bin/python" host_lock_receipt.py --job "$lock_job" --out "$lock_file"; then
    echo lock > monitor-failure.txt; kill -TERM "$main_pid"; exit 1
  fi
  sleep 5
done) & monitor=$!
stage=copy
mkdir qdrant
"$venv/bin/python" copy_baseline.py --source "$previous/storage" --destination "$PWD/qdrant/storage" --receipt copy-receipt.json & active=$!
wait "$active"; active=''
cp "$previous/qdrant" qdrant/qdrant
printf '%s  %s\n' f2b95d1c938433cb249685a2f194db5621bce953890e3e12643e24b31c56cb74 qdrant/qdrant | shasum -a 256 -c -
export QDRANT__SERVICE__HOST=127.0.0.1 QDRANT__SERVICE__HTTP_PORT=16343 QDRANT__SERVICE__GRPC_PORT=16344 QDRANT__TELEMETRY_DISABLED=true
(cd qdrant && exec ./qdrant) > server.log 2>&1 & server=$!
stage=readback
for i in {1..60}; do if curl -fsS http://127.0.0.1:16343/ > server.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
"$venv/bin/python" qdrant_verify.py --documents "$data/documents.txt" --document-vectors "$vectors/document-vectors.jsonl" --collection scifact_benchmarks --port 16343 --receipt readback.json & active=$!
wait "$active"; active=''
kill "$server"
if wait "$server"; then server_status=0; else server_status=$?; fi
server=''
printf '%s\n' "$server_status" > server-exit.txt
case "$server_status" in 0|143) ;; *) echo 'unexpected server exit' >&2; exit 1;; esac
stage=link
"$venv/bin/python" host_lock_receipt.py --job "$lock_job" --out lock-final.json
"$venv/bin/python" - <<'PYLOCK'
import json
from pathlib import Path
start, end = (json.loads(Path(name).read_text()) for name in ('lock-start.json', 'lock-final.json'))
for key in ('owner_pid', 'work_pgid', 'started_at', 'job', 'host'):
    if start[key] != end[key]: raise ValueError(f'lock owner changed: {key}')
PYLOCK
kill -0 "$monitor"
test ! -e monitor-failure.txt
"$venv/bin/python" - <<'PY'
import hashlib, json
from pathlib import Path
from bind_manifest import validate_baseline_link, validate_readback
def digest(path): return hashlib.sha256(Path(path).read_bytes()).hexdigest()
def write(path, obj):
    with open(path, 'x') as out: json.dump(obj, out, indent=2, sort_keys=True); out.write('\n')
receipt = json.loads(Path('copy-receipt.json').read_text())
readback = json.loads(Path('readback.json').read_text())
validate_readback(readback, 'qdrant')
if receipt['status'] != 'verified': raise ValueError('copy failed')
write('baseline-inventory.json', {'inventory': receipt['inventory']})
check = {'status': 'verified', 'inventory_sha256': digest('baseline-inventory.json'),
         'source': receipt['source'], 'copy': receipt['destination'], 'file_count': receipt['file_count']}
write('copy-check.json', check)
link = {'schema': 'scifact-baseline-readback-link-v1', 'engine': 'qdrant',
        'copy_check_sha256': digest('copy-check.json'), 'baseline_inventory_sha256': digest('baseline-inventory.json'),
        'readback_sha256': digest('readback.json'), 'server_exit': int(Path('server-exit.txt').read_text())}
artifacts = {name: {'sha256': digest(path)} for name, path in [('qdrant_copy_check', 'copy-check.json'), ('qdrant_baseline_inventory', 'baseline-inventory.json'), ('qdrant_readback', 'readback.json')]}
validate_baseline_link(link, check, artifacts, 'qdrant')
write('baseline-readback-link.json', link)
PY
shasum -a 256 copy-receipt.json baseline-inventory.json copy-check.json readback.json server-exit.txt baseline-readback-link.json lock-start.json lock-final.json > receipts.sha256
df -Pk "$root" > disk-after.txt
stage=complete
