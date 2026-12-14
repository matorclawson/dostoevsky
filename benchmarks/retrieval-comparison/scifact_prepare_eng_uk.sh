#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
url=https://public.ukp.informatik.tu-darmstadt.de/thakur/BEIR/datasets/scifact.zip
curl -fL --retry 2 "$url" -o scifact.zip
test "$(md5 -q scifact.zip)" = 5f7d1de60b170fc8027bb7898e2efca1
echo '536e14446a0ba56ed1398ab1055f39fe852686ecad24a6306c80c490fa8e0165  scifact.zip' | shasum -a 256 -c -
shasum -a 256 scifact.zip > archive.sha256
python3 - <<'PY'
from pathlib import Path
from zipfile import ZipFile
members = ('scifact/corpus.jsonl', 'scifact/queries.jsonl', 'scifact/qrels/test.tsv')
with ZipFile('scifact.zip') as archive:
    for name in members:
        data = archive.read(name)
        path = Path('source-data') / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
PY
python3 beir_to_canonical.py --corpus source-data/scifact/corpus.jsonl --queries source-data/scifact/queries.jsonl --qrels source-data/scifact/qrels/test.tsv --out canonical
shasum -a 256 canonical/corpus.jsonl canonical/documents.txt canonical/queries.tsv canonical/qrels.tsv canonical/manifest.json > canonical.sha256
cat <<'EOF' | shasum -a 256 -c -
a709af1800e845f0c26cec7550aaef9b6eb230c29648cf0d8a129309cc6cf447  canonical/corpus.jsonl
bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4  canonical/documents.txt
d7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb  canonical/queries.tsv
ad0f3edbb039406f0bbaee01fc566ea6a36ccab1cf2ebdbda5520b1de39634f7  canonical/qrels.tsv
EOF
df -g "$root" > disk-after.txt
echo 'SciFact test inputs prepared and validated'
