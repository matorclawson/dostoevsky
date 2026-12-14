#!/usr/bin/env python3
"""Gate-only bounded check of scope cleanup after an uncatchable guard kill."""
import os
from pathlib import Path
import subprocess
import sys
import time

result = Path(os.environ['ZEO_RESULT'])
stage = Path(os.environ['ZEO_STAGE'])
ready = result / 'kill-workload.pid'
unit = stage.name + '.scope'
guard = subprocess.Popen([
    sys.executable, 'input/linux_scoped_disk_guard.py',
    '--min-free-mib', '10240', '--interval-seconds', '0.2',
    '--memory-mib', '128', '--cpu-percent', '25', '--',
    '/bin/bash', '-c',
    'echo $$$$ > "$ZEO_RESULT/kill-workload.pid.tmp" && '
    'mv "$ZEO_RESULT/kill-workload.pid.tmp" "$ZEO_RESULT/kill-workload.pid" && exec sleep 15',
])
try:
    deadline = time.monotonic() + 10
    while not ready.exists():
        if guard.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError('workload did not become ready')
        time.sleep(0.1)
    pid = int(ready.read_text())
    guard.kill()
    guard.wait(timeout=5)
    time.sleep(0.5)
    os.kill(pid, 0)
    print('workload remains after SIGKILL of guard; external cleanup is required', flush=True)
    stopped = subprocess.run(['systemctl', '--user', 'stop', unit], timeout=15, check=False)
    if stopped.returncode:
        raise RuntimeError('external scope stop failed')
    for _ in range(50):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.1)
    else:
        raise RuntimeError('workload PID still exists after external stop')
    print('external scope stop removed workload', flush=True)
finally:
    if guard.poll() is None:
        guard.kill()
        guard.wait()
    subprocess.run(['systemctl', '--user', 'stop', unit], timeout=15, check=False)
