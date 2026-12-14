#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1 OPENBLAS_NUM_THREADS=1
python="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv/bin/python"
data="$root/jobs/dostoevsky-benchmarks-scifact-20261213-01/canonical"
vectors="$root/jobs/dostoevsky-benchmarks-scifact-vectors-20261213-01/vectors"
qdrant="$root/jobs/dostoevsky-benchmarks-scifact-queries-20261213-01/qdrant-run.tsv"
chroma="$root/jobs/dostoevsky-benchmarks-scifact-readback-20261213-01/chroma-run.tsv"
cat <<CHECK | shasum -a 256 -c -
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  $data/documents.txt
d7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb  $data/queries.tsv
b0d1ab877793c173b86f2a48377de2a60ba572d22de4776839511a7952414178  $vectors/document-vectors.jsonl
fce53eee53f4dbe75750e1efd09a67de88e63755c093ed4db131e2147938a1ce  $vectors/query-vectors.jsonl
d116dd3db87eb3109db57df9638ff493f815b998cd65c77f043c45b13072c660  $qdrant
ff998017ccd31b61b586e5135cbabc8e781d9148ee8ef3e8b576012745298680  $chroma
CHECK
main_pid=$$
(while kill -0 "$main_pid" 2>/dev/null; do free=$(free_kib); printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log; if test "$free" -lt 52428800; then kill -TERM "$main_pid"; exit 1; fi; sleep 5; done) &
monitor=$!
trap 'kill "$monitor" 2>/dev/null || true; wait "$monitor" 2>/dev/null || true' EXIT
"$python" exact_vectors.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --document-vectors "$vectors/document-vectors.jsonl" --query-vectors "$vectors/query-vectors.jsonl" --k 100 --out exact.tsv --receipt exact-receipt.json
"$python" verify_exact_numpy.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --document-vectors "$vectors/document-vectors.jsonl" --query-vectors "$vectors/query-vectors.jsonl" --exact exact.tsv --out independent-check.json
for engine in qdrant chroma; do
  if test "$engine" = qdrant; then run="$qdrant"; else run="$chroma"; fi
  for k in 10 100; do
    "$python" ann_recall.py --documents "$data/documents.txt" --queries "$data/queries.tsv" --exact exact.tsv --ann "$run" --k "$k" --out "$engine-ann-$k.json"
  done
done
shasum -a 256 exact.tsv exact-receipt.json independent-check.json *-ann-*.json > receipts.sha256
df -g "$root" > disk-after.txt
