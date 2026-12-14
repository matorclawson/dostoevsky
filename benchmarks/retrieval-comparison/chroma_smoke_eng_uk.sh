#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock from a fresh directory under ENG-UK ZEO_ROOT/jobs.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" UV_CACHE_DIR="$PWD/uv-cache" XDG_CACHE_HOME="$PWD/cache" ANONYMIZED_TELEMETRY=False PYTHONDONTWRITEBYTECODE=1
/Users/Shared/zeo/bin/python3 -c 'import platform, sys; assert sys.version_info[:3] == (3, 12, 13) and platform.system() == "Darwin" and platform.machine() == "arm64", "requires ENG-UK CPython 3.12.13 on Darwin arm64"'
/Users/Shared/zeo/bin/uv venv --python /Users/Shared/zeo/bin/python3 .venv
/Users/Shared/zeo/bin/uv pip install --python .venv/bin/python --require-hashes --only-binary :all: -r chroma-eng-uk-requirements.lock
/Users/Shared/zeo/bin/uv pip freeze --python .venv/bin/python > installed.txt
printf 'doc-a\ndoc-b\ndoc-c\n' > documents.txt
printf 'q-a\tfirst\nq-b\tsecond\n' > queries.tsv
printf '%s\n' '{"id":"doc-a","vector":[1,0]}' '{"id":"doc-b","vector":[0,1]}' '{"id":"doc-c","vector":[-1,0]}' > docs.jsonl
printf '%s\n' '{"id":"q-a","vector":[1,0]}' '{"id":"q-b","vector":[0,1]}' > queries.jsonl
.venv/bin/python chroma_embedded.py --documents documents.txt --queries queries.tsv --document-vectors docs.jsonl --query-vectors queries.jsonl --database db --batch-size 2 --k 2 --out run.tsv --receipt receipt.json
.venv/bin/python -c 'from pathlib import Path; rows=Path("run.tsv").read_text().splitlines(); assert len(rows)==4 and rows[0].split("\t")[:2]==["q-a","doc-a"] and rows[2].split("\t")[:2]==["q-b","doc-b"], rows'
df -g "$root" > disk-after.txt
echo 'Chroma smoke passed'
