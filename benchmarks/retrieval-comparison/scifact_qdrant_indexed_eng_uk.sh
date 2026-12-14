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
"$root/bin/python3" environment_receipt.py --data-dir "$root" --lock-receipt "dt host-lock dostoevsky-scifact-indexed-resources; see launch log" --out environment.json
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
ad0f3edbb039406f0bbaee01fc566ea6a36ccab1cf2ebdbda5520b1de39634f7  $data/qrels.tsv
ff998017ccd31b61b586e5135cbabc8e781d9148ee8ef3e8b576012745298680  $root/jobs/dostoevsky-benchmarks-scifact-readback-20261213-01/chroma-run.tsv
d116dd3db87eb3109db57df9638ff493f815b998cd65c77f043c45b13072c660  $root/jobs/dostoevsky-benchmarks-scifact-exact-20261213-01/exact.tsv
CHECK
for port in 16333 16334; do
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
code=$(curl -sS -o tune-response.json -w '%{http_code}' -X PATCH -H 'Content-Type: application/json' --data '{"optimizers_config":{"indexing_threshold":100,"default_segment_number":1},"hnsw_config":{"full_scan_threshold":10}}' http://127.0.0.1:16333/collections/scifact_benchmarks)
if test "$code" != 200; then cat tune-response.json >&2; exit 1; fi
"$venv/bin/python" - <<'PYWAIT'
import json, time, urllib.request
url = 'http://127.0.0.1:16333/collections/scifact_benchmarks'
with open('index-wait.jsonl', 'x') as out:
    for attempt in range(120):
        with urllib.request.urlopen(url, timeout=10) as response:
            item = json.load(response)['result']
        out.write(json.dumps({'attempt': attempt, 'status': item['status'], 'points': item['points_count'], 'indexed': item['indexed_vectors_count']}) + '\n')
        out.flush()
        if item['status'] == 'green' and item['points_count'] == 5183 and item['indexed_vectors_count'] == 5183:
            break
        time.sleep(1)
    else:
        raise SystemExit('index did not become complete within 120 seconds')
PYWAIT
"$venv/bin/python" qdrant_verify.py --documents "$data/documents.txt" --document-vectors "$vectors/document-vectors.jsonl" --collection scifact_benchmarks --port 16333 --receipt post-index-verify.json
curl -fsS http://127.0.0.1:16333/collections/scifact_benchmarks > qdrant-before-query.json
curl -fsS "http://127.0.0.1:16333/telemetry?details_level=6" > telemetry-before.json
"$venv/bin/python" sample_query_resources.py --service-pid "$server" --samples resources.jsonl --receipt resources-receipt.json -- "$venv/bin/python" qdrant_queries.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --query-vectors "$vectors/query-vectors.jsonl" --collection scifact_benchmarks --port 16333 --k 100 --warmup-passes 1 --measured-passes 20 --all-results all-results.jsonl --out qdrant-run.tsv --receipt qdrant-query-receipt.json
curl -fsS http://127.0.0.1:16333/collections/scifact_benchmarks > qdrant-after-query.json
curl -fsS "http://127.0.0.1:16333/telemetry?details_level=6" > telemetry-after.json
for engine in qdrant chroma; do
  if test "$engine" = chroma; then run="$root/jobs/dostoevsky-benchmarks-scifact-readback-20261213-01/chroma-run.tsv"; else run=qdrant-run.tsv; fi
  "$venv/bin/python" score_run.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --qrels "$data/qrels.tsv" --run "$run" --out "$engine-score.json"
done
"$venv/bin/python" summarize_query_resources.py --query-receipt qdrant-query-receipt.json --sampler-receipt resources-receipt.json --samples resources.jsonl --out resources-summary.json
"$venv/bin/python" ann_recall.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --exact "$root/jobs/dostoevsky-benchmarks-scifact-exact-20261213-01/exact.tsv" --ann qdrant-run.tsv --k 100 --out qdrant-ann-100.json
kill "$server"
if wait "$server"; then server_status=0; else server_status=$?; fi
server=''
printf '%s\n' "$server_status" > server-exit.txt
case "$server_status" in 0|143) ;; *) echo 'unexpected server exit' >&2; exit 1;; esac
"$venv/bin/python" persistent_storage_receipt.py --root storage "$PWD/qdrant/storage" --root snapshots "$PWD/qdrant/snapshots" --out storage-receipt.json
shasum -a 256 resources-summary.json all-results.jsonl server-exit.txt storage-receipt.json environment.json resources.jsonl resources-receipt.json post-index-verify.json tune-response.json index-wait.jsonl qdrant-ann-100.json qdrant-receipt.json qdrant-before-query.json qdrant-after-query.json telemetry-before.json telemetry-after.json qdrant-query-receipt.json qdrant-run.tsv qdrant-score.json chroma-score.json > receipts.sha256
df -g "$root" > disk-after.txt
