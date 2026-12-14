#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock from a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" UV_CACHE_DIR="$PWD/uv-cache" XDG_CACHE_HOME="$PWD/cache" ANONYMIZED_TELEMETRY=False PYTHONDONTWRITEBYTECODE=1
/Users/Shared/zeo/bin/python3 -c 'import platform, sys; assert sys.version_info[:3] == (3, 12, 13) and platform.system() == "Darwin" and platform.machine() == "arm64"'
/Users/Shared/zeo/bin/uv venv --python /Users/Shared/zeo/bin/python3 .venv
/Users/Shared/zeo/bin/uv pip install --python .venv/bin/python --require-hashes --only-binary :all: -r chroma-eng-uk-requirements.lock
/Users/Shared/zeo/bin/uv pip freeze --python .venv/bin/python > installed.txt
shasum -a 256 .venv/lib/python3.12/site-packages/chromadb_rust_bindings/*.so > server-binding.sha256
.venv/bin/chroma --version > cli-version.txt
if lsof -nP -iTCP:18000 -sTCP:LISTEN >/dev/null; then echo 'smoke port already in use' >&2; exit 1; fi
printf 'doc-a\ndoc-b\ndoc-c\n' > documents.txt
printf 'q-a\tfirst\nq-b\tsecond\n' > queries.tsv
printf '%s\n' '{"id":"doc-a","vector":[1,0]}' '{"id":"doc-b","vector":[0,1]}' '{"id":"doc-c","vector":[-1,0]}' > docs.jsonl
printf '%s\n' '{"id":"q-a","vector":[1,0]}' '{"id":"q-b","vector":[0,1]}' > queries.jsonl
.venv/bin/chroma run --path "$PWD/db" --host 127.0.0.1 --port 18000 > server.log 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
for i in {1..60}; do
  if curl -fsS http://127.0.0.1:18000/api/v2/heartbeat > heartbeat.json 2>/dev/null && kill -0 "$pid" 2>/dev/null; then break; fi
  kill -0 "$pid" 2>/dev/null || { echo 'server exited' >&2; exit 1; }
  sleep 1
done
.venv/bin/python chroma_embedded.py --documents documents.txt --queries queries.tsv --document-vectors docs.jsonl --query-vectors queries.jsonl --host 127.0.0.1 --port 18000 --batch-size 2 --k 2 --out run.tsv --receipt receipt.json
.venv/bin/python -c 'from pathlib import Path; rows=Path("run.tsv").read_text().splitlines(); assert len(rows)==4 and rows[0].split("\t")[:2]==["q-a","doc-a"] and rows[2].split("\t")[:2]==["q-b","doc-b"], rows'
df -g "$root" > disk-after.txt
echo 'Chroma HTTP smoke passed'
