#!/usr/bin/env python3
"""Report known sizing inputs and refuse admission while hard bounds are absent."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

p = argparse.ArgumentParser()
p.add_argument('--sizes', type=Path, required=True)
p.add_argument('--sizes-sha256', required=True)
p.add_argument('--records', type=int, required=True)
p.add_argument('--path', type=Path, required=True)
a = p.parse_args()
if a.records < 1 or not re.fullmatch('[0-9a-f]{64}', a.sizes_sha256):
    p.error('positive records and lowercase size-file SHA-256 required')
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
path = a.path.resolve(strict=True)
if not path.is_relative_to(root/'jobs'):
    p.error('path must be under ZEO_ROOT/jobs')
h = hashlib.sha256(); count = 0; total = 0; distinct = set()
with a.sizes.open('rb') as f:
    for line in f:
        h.update(line)
        if count < a.records:
            n = int(line)
            if not 0 <= n <= 1_000_000:
                p.error('size outside record limit')
            count += 1; total += n; distinct.add(n)
if h.hexdigest() != a.sizes_sha256 or count != a.records:
    p.error('size file hash or record count mismatch')
status = subprocess.run(['/Users/Shared/zeo/bin/dt', 'host-lock', '--status', '--json'], capture_output=True, text=True, check=True, timeout=20)
lock = json.loads(status.stdout)['data']
slots = lock['slots']
if type(lock['slotCount']) is not int or len(slots) != lock['slotCount'] or any(type(s['held']) is not bool for s in slots):
    p.error('invalid host-lock status')
memory = int(subprocess.run(['/usr/sbin/sysctl', '-n', 'hw.memsize'], capture_output=True, text=True, check=True, timeout=10).stdout)
disk = shutil.disk_usage(path)
report = {
    'admitted':False, 'reason':['shared-volume concurrent writers have no enforced bound', 'job maximum disk growth is not proven', 'host and process memory maxima are not proven'],
    'records':count, 'sizes_sha256':h.hexdigest(), 'logical_payload_bytes':total,
    'distinct_sizes':len(distinct), 'unique_payload_bytes':sum(distinct),
    'disk_free_bytes_snapshot':disk.free, 'required_floor_bytes':50*1024**3,
    'physical_memory_bytes':memory, 'host_lock_slots':lock['slotCount'], 'host_lock_slots_held_snapshot':sum(s['held'] for s in slots),
    'scope':'diagnostic observations, not reservations or upper bounds',
}
print(json.dumps(report, sort_keys=True))
sys.exit(75)
