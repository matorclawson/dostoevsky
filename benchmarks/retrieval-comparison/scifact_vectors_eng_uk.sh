#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
data="$root/jobs/dostoevsky-benchmarks-scifact-20261213-01/canonical"
model="$root/jobs/dostoevsky-benchmarks-minilm-20261213-01/model"
python="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv/bin/python"
cat <<EOF | shasum -a 256 -c -
a709af1800e845f0c26cec7550aaef9b6eb230c29648cf0d8a129309cc6cf447  $data/corpus.jsonl
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  $data/documents.txt
d7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb  $data/queries.tsv
EOF
"$python" minilm_vectors.py --corpus "$data/corpus.jsonl" --documents "$data/documents.txt" --queries "$data/queries.tsv" --model-dir "$model" --out vectors > generation.log 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
while kill -0 "$pid" 2>/dev/null; do
  free=$(free_kib)
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log
  if test "$free" -lt 52428800; then echo 'free space fell below 50 GiB' >&2; kill "$pid"; wait "$pid" || true; exit 1; fi
  sleep 5
done
wait "$pid"
trap - EXIT
"$python" - "$data" <<'PY'
import json, math, sys
from pathlib import Path
data = Path(sys.argv[1])
expected = {'document': data.joinpath('documents.txt').read_text().splitlines(),
            'query': [line.split('\t', 1)[0] for line in data.joinpath('queries.tsv').read_text().splitlines()]}
for kind, ids in expected.items():
    rows = [json.loads(line) for line in Path(f'vectors/{kind}-vectors.jsonl').read_text().splitlines()]
    if [row['id'] for row in rows] != ids:
        raise ValueError(f'{kind} IDs or ordering differ')
    for row in rows:
        vec = row['vector']
        if len(vec) != 384 or any(not isinstance(v, (int, float)) or not math.isfinite(v) for v in vec):
            raise ValueError(f'{kind} vector is malformed')
        if abs(math.sqrt(math.fsum(v*v for v in vec)) - 1.0) > 1e-5:
            raise ValueError(f'{kind} vector is not normalized')
print('full vector inventory, dimensions and norms verified')
PY
shasum -a 256 vectors/document-vectors.jsonl vectors/query-vectors.jsonl vectors/receipt.json > vectors.sha256
df -g "$root" > disk-after.txt
echo 'SciFact common vectors generated and verified'
