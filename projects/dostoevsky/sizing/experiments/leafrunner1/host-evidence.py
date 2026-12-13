#!/usr/bin/env python3
"""Capture macOS host observations; this is not a capacity reservation."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess

p = argparse.ArgumentParser()
p.add_argument('--path', type=Path, required=True)
a = p.parse_args()
if platform.system() != 'Darwin':
    p.error('this receipt requires macOS')
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
path = a.path.resolve(strict=True)
if not path.is_relative_to(root):
    p.error('path must be under ZEO_ROOT')

def output(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, timeout=10).stdout.strip()

memory = int(output('/usr/sbin/sysctl', '-n', 'hw.memsize'))
cores = int(output('/usr/sbin/sysctl', '-n', 'hw.logicalcpu'))
if memory <= 0 or cores <= 0:
    p.error('invalid host memory or CPU count')
usage = shutil.disk_usage(path)
report = {
    'observed_utc': datetime.now(timezone.utc).isoformat(),
    'hostname': platform.node(), 'system': platform.system(), 'release': platform.release(),
    'machine': platform.machine(), 'logical_cpus': cores, 'memory_total_bytes': memory,
    'load_average': os.getloadavg(), 'disk_total_bytes': usage.total, 'disk_free_bytes': usage.free,
    'filesystem': output('/bin/df', '-k', str(path)),
    'vm_stat': output('/usr/bin/vm_stat'),
    'memory_pressure': output('/usr/bin/memory_pressure', '-Q'),
    'scope': 'point-in-time host observation; not a memory or disk reservation',
}
print(json.dumps(report, sort_keys=True))
