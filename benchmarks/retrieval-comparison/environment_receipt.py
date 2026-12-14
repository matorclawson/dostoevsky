#!/usr/bin/env python3
"""Capture a benchmark host inventory; run under the host lock before measurement."""
import argparse
import datetime
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess


def command(argv):
    try:
        result = subprocess.run(argv, capture_output=True, text=True, timeout=10, check=False)
        return {'argv': argv, 'exit_code': result.returncode, 'stdout': result.stdout, 'stderr': result.stderr}
    except (OSError, subprocess.TimeoutExpired) as error:
        return {'argv': argv, 'error': str(error)}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--data-dir', required=True, type=Path)
    p.add_argument('--lock-receipt', required=True, help='host-lock receipt or identifier; independently verify ownership')
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--min-free-gib', type=float, default=50, help='minimum free GiB; exit nonzero below this floor')
    a = p.parse_args()
    if not 0 <= a.min_free_gib < float('inf'):
        p.error('min-free-gib must be finite and nonnegative')
    path = a.data_dir.resolve(strict=True)
    usage = shutil.disk_usage(path)
    floor = int(a.min_free_gib * (1024 ** 3))
    system = platform.system()
    commands = [['uname', '-a'], ['uptime'], ['git', 'rev-parse', 'HEAD']]
    if system == 'Darwin':
        commands += [['sysctl', '-n', 'machdep.cpu.brand_string'], ['sysctl', '-n', 'hw.memsize'],
                     ['df', '-k', str(path)], ['mount'], ['pmset', '-g', 'custom']]
    elif system == 'Linux':
        commands += [['lscpu'], ['free', '-b'], ['findmnt', '-T', str(path), '-o', 'TARGET,SOURCE,FSTYPE,OPTIONS'],
                     ['cat', '/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor']]
    data = {'utc': datetime.datetime.now(datetime.timezone.utc).isoformat(), 'host': platform.node(),
            'platform': platform.platform(), 'python': platform.python_version(), 'cpu_count': os.cpu_count(),
            'affinity': sorted(os.sched_getaffinity(0)) if hasattr(os, 'sched_getaffinity') else None,
            'data_dir': str(path), 'disk_bytes': {'total': usage.total, 'used': usage.used, 'free': usage.free},
            'lock_receipt': a.lock_receipt,
            'min_free_bytes': floor, 'free_floor_met': usage.free >= floor,
            'commands': [command(c) for c in commands],
            'note': 'Inventory only; does not establish lock ownership, resource isolation, engine configuration or available capacity throughout a run.'}
    with a.out.open('x', encoding='utf-8') as dest:
        json.dump(data, dest, indent=2)
        dest.write('\n')
    if usage.free < floor:
        p.exit(1, f'free space below floor: {usage.free} < {floor} bytes; receipt written\n')


if __name__ == '__main__':
    main()
