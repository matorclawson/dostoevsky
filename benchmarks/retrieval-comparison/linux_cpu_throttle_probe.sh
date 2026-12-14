#!/bin/bash
# Short single-process CPU quota probe, only through the gate runner.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
if [[ ${1:-} != inside ]]; then
  exec >"$ZEO_RESULT/cpu-throttle.log" 2>&1
  date -u +%FT%TZ
  exec systemd-run --user --scope --quiet -p CPUQuota=25% -p MemoryMax=128M /bin/bash "$0" inside
fi
python3 - <<'PY'
from pathlib import Path
import time

parts = Path('/proc/self/cgroup').read_text().strip().split(':', 2)
assert len(parts) == 3 and parts[:2] == ['0', ''] and parts[2].startswith('/')
assert '..' not in parts[2].split('/')
root = Path('/sys/fs/cgroup') / parts[2].lstrip('/')
quota, period = (root / 'cpu.max').read_text().split()
assert int(quota) * 4 == int(period), (quota, period)
assert int((root / 'memory.max').read_text()) == 128 * 1024 * 1024
def stats():
    return {k: int(v) for k, v in (line.split() for line in (root / 'cpu.stat').read_text().splitlines())}
before = stats()
wall_start, cpu_start = time.monotonic(), time.process_time()
while time.monotonic() - wall_start < 3.0:
    pass
wall, cpu = time.monotonic() - wall_start, time.process_time() - cpu_start
after = stats()
print(f'cgroup={parts[2]} cpu.max={quota} {period} wall_seconds={wall:.3f} cpu_seconds={cpu:.3f}')
print(f'nr_throttled_before={before["nr_throttled"]} nr_throttled_after={after["nr_throttled"]}')
print(f'throttled_usec_before={before["throttled_usec"]} throttled_usec_after={after["throttled_usec"]}')
assert after['nr_throttled'] > before['nr_throttled']
assert after['throttled_usec'] > before['throttled_usec']
print('CPU throttle observed')
PY
