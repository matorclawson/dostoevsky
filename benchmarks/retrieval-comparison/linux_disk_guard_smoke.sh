#!/bin/bash
# Small gate-only checks: normal monitoring and pre-start floor refusal.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
mkdir "$ZEO_RESULT/normal" "$ZEO_RESULT/refused"
ZEO_RESULT="$ZEO_RESULT/normal" python3 input/linux_scoped_disk_guard.py \
  --min-free-mib 10240 --interval-seconds 0.2 --memory-mib 128 --cpu-percent 25 -- sleep 2
set +e
ZEO_RESULT="$ZEO_RESULT/refused" python3 input/linux_scoped_disk_guard.py \
  --min-free-mib 999999 --interval-seconds 0.2 --memory-mib 128 --cpu-percent 25 -- \
  /bin/bash -c 'touch "$ZEO_RESULT/should-not-run"'
status=$?
set -e
[[ "$status" == 1 && ! -e "$ZEO_RESULT/refused/should-not-run" ]]
python3 - <<'PY'
import json, os
from pathlib import Path
r = Path(os.environ['ZEO_RESULT'])
normal = json.loads((r / 'normal/disk-guard.json').read_text())
refused = json.loads((r / 'refused/disk-guard.json').read_text())
samples = (r / 'normal/disk-guard-samples.jsonl').read_text().splitlines()
assert normal['status'] == 'passed' and normal['command_exit'] == 0
assert len(samples) >= 3
assert refused['status'] == 'failed' and refused['reason'] == 'disk_floor'
print('normal sampling and pre-start refusal passed')
PY
