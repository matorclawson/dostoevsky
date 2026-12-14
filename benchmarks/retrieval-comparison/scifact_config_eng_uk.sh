#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Inspect copies of the prior stores under dt host-lock, in a fresh ENG-UK job.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1 ANONYMIZED_TELEMETRY=False
venv="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv"
qjob="$root/jobs/dostoevsky-benchmarks-scifact-queries-20261213-01"
cjob="$root/jobs/dostoevsky-benchmarks-scifact-readback-20261213-01"
archive="$root/jobs/dostoevsky-benchmarks-qdrant-smoke-20261213-0638/qdrant.tar.gz"
cat <<CHECK | shasum -a 256 -c -
aa68b0cfeb32a042b12af06de72f30c550e3407c851156693b0edd64b9db9729  $archive
e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a  $venv/lib/python3.12/site-packages/chromadb_rust_bindings/chromadb_rust_bindings.abi3.so
2db2a922d9697d966b4866768e1688ef4c35bc72ff2daf4249f78da5f1cc9b66  $qjob/qdrant-receipt.json
85db902b2b398b52bee50fc467c1914ecdb3de0637073fa039d17be952fd8f53  $cjob/chroma-receipt.json
CHECK
for port in 16333 16334 18000; do if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null; then echo "port $port in use" >&2; exit 1; fi; done
main_pid=$$
(while kill -0 "$main_pid" 2>/dev/null; do free=$(free_kib); printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log; if test "$free" -lt 52428800; then kill -TERM "$main_pid"; exit 1; fi; sleep 5; done) & monitor=$!
server=''
cleanup() { test -z "$server" || kill "$server" 2>/dev/null || true; kill "$monitor" 2>/dev/null || true; wait 2>/dev/null || true; }
trap cleanup EXIT
mkdir qdrant
(cd qdrant && tar -xzf "$archive")
cp -R "$qjob/qdrant/storage" qdrant/storage
cp -R "$cjob/chroma-db" chroma-db
export QDRANT__SERVICE__HOST=127.0.0.1 QDRANT__SERVICE__HTTP_PORT=16333 QDRANT__SERVICE__GRPC_PORT=16334 QDRANT__TELEMETRY_DISABLED=true
(cd qdrant && exec ./qdrant) > qdrant.log 2>&1 & server=$!
for i in {1..60}; do if curl -fsS http://127.0.0.1:16333/ > qdrant-server.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
curl -fsS http://127.0.0.1:16333/collections/scifact_benchmarks > qdrant-collection.json
kill "$server"; wait "$server" || true; server=''
"$venv/bin/chroma" run --path "$PWD/chroma-db" --host 127.0.0.1 --port 18000 > chroma.log 2>&1 & server=$!
for i in {1..60}; do if curl -fsS http://127.0.0.1:18000/api/v2/heartbeat > chroma-heartbeat.json 2>/dev/null; then break; fi; kill -0 "$server"; sleep 1; done
"$venv/bin/python" - <<'PY'
import json, chromadb
client = chromadb.HttpClient(host='127.0.0.1', port=18000)
collection = client.get_collection('scifact_benchmarks', embedding_function=None)
result = {'client_version': chromadb.__version__, 'server_version': client.get_version(), 'count': collection.count(), 'configuration': collection.configuration, 'metadata': collection.metadata}
with open('chroma-collection.json', 'x') as out:
    json.dump(result, out, indent=2, allow_nan=False)
    out.write('\n')
PY
shasum -a 256 qdrant-server.json qdrant-collection.json chroma-collection.json > config.sha256
df -g "$root" > disk-after.txt
