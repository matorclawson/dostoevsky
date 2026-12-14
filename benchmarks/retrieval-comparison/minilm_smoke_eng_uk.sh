#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock from a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
test "$(df -Pk "$root" | awk 'NR==2 {print $4}')" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
python=/Users/Shared/zeo/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv/bin/python
model=/Users/Shared/zeo/jobs/dostoevsky-benchmarks-minilm-20261213-01/model
printf 'doc-a\ndoc-b\n' > documents.txt
printf 'q-a\talpha query\nq-b\tbeta query\n' > queries.tsv
"$python" -c 'import json; from pathlib import Path; rows=[{"id":"doc-a","title":"Alpha","text":"short text"},{"id":"doc-b","title":"Beta","text":"word "*400}]; Path("corpus.jsonl").write_text("".join(json.dumps(r)+"\n" for r in rows))'
for size in 1 2; do
  "$python" minilm_vectors.py --corpus corpus.jsonl --documents documents.txt --queries queries.tsv --model-dir "$model" --batch-size "$size" --out "batch-$size"
done
"$python" - <<'PY'
import json, math
from pathlib import Path
for kind in ('document', 'query'):
    a, b = [[json.loads(line) for line in Path(f'batch-{n}/{kind}-vectors.jsonl').read_text().splitlines()] for n in (1, 2)]
    assert [x['id'] for x in a] == [x['id'] for x in b]
    for x, y in zip(a, b):
        assert len(x['vector']) == 384 and abs(math.sqrt(sum(v*v for v in x['vector'])) - 1) < 1e-5
        assert max(abs(i-j) for i, j in zip(x['vector'], y['vector'])) < 1e-5
receipt = json.loads(Path('batch-2/receipt.json').read_text())
assert receipt['counts']['document']['truncated'] == 1, receipt
PY
df -g "$root" > disk-after.txt
echo 'MiniLM batch and truncation smoke passed'
