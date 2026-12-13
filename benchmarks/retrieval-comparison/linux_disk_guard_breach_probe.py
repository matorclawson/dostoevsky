#!/usr/bin/env python3
"""Gate-only simulated post-start disk breach, sampling or stop failure."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import sys
import time

parser = argparse.ArgumentParser()
parser.add_argument('--mode', choices=('floor', 'sample-error', 'stop-error'), default='floor')
parser.add_argument('--bind-service', action='store_true')
args = parser.parse_args()
mode = args.mode
result = Path(os.environ['ZEO_RESULT'])
ready = result / 'workload.pid'
spec = importlib.util.spec_from_file_location('guard', 'input/linux_scoped_disk_guard.py')
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)
real_statvfs = os.statvfs
samples = 0

def simulated_statvfs(path):
    global samples
    samples += 1
    value = real_statvfs(path)
    if samples > 1 and ready.exists():
        if mode == 'sample-error':
            raise OSError('simulated_statvfs_failure')
        # Only the free-space reading is simulated; no disk space is consumed.
        values = list(value)
        values[4] = 0  # f_bavail
        return os.statvfs_result(values)
    return value

guard.os.statvfs = simulated_statvfs
if mode == 'stop-error':
    real_run = guard.subprocess.run
    def simulated_stop(command, **kwargs):
        if command[:3] == ['systemctl', '--user', 'stop']:
            return guard.subprocess.CompletedProcess(command, 1)
        return real_run(command, **kwargs)
    guard.subprocess.run = simulated_stop
sys.argv = ['guard'] + (['--bind-service'] if args.bind_service else []) + ['--min-free-mib', '10240', '--interval-seconds', '0.2',
            '--memory-mib', '128', '--cpu-percent', '25', '--',
            '/bin/bash', '-c',
            'echo $$$$ > "$ZEO_RESULT/workload.pid.tmp" && '
            'mv "$ZEO_RESULT/workload.pid.tmp" "$ZEO_RESULT/workload.pid" && exec sleep '
            + ('3' if mode == 'stop-error' else '30')]
status = guard.main()
receipt = json.loads((result / 'disk-guard.json').read_text())
expected_reason = {'floor': 'disk_floor', 'sample-error': 'simulated_statvfs_failure',
                   'stop-error': 'scope_stop_failed'}[mode]
assert status == 1 and receipt['reason'] == expected_reason, receipt
assert receipt.get('stop_exit') == (1 if mode == 'stop-error' else 0), receipt
pid = int(ready.read_text())
for _ in range(50):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        break
    time.sleep(0.1)
else:
    raise AssertionError('workload PID still exists after scope stop')
print(f'simulated post-start {mode}: expected receipt and workload exit observed')
