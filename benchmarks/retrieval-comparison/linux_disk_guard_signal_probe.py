#!/usr/bin/env python3
"""Gate-only probe of guard cleanup after a handled SIGTERM."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

result = Path(os.environ['ZEO_RESULT'])
stage = Path(os.environ['ZEO_STAGE'])
ready = result / 'signal-workload.pid'
unit = stage.name + '.scope'
guard = subprocess.Popen([
    sys.executable, 'input/linux_scoped_disk_guard.py',
    '--min-free-mib', '10240', '--interval-seconds', '0.2',
    '--memory-mib', '128', '--cpu-percent', '25', '--',
    '/bin/bash', '-c',
    'echo $$$$ > "$ZEO_RESULT/signal-workload.pid.tmp" && '
    'mv "$ZEO_RESULT/signal-workload.pid.tmp" "$ZEO_RESULT/signal-workload.pid" && exec sleep 30',
])
try:
    deadline = time.monotonic() + 15
    while not ready.exists():
        if guard.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError('workload did not become ready')
        time.sleep(0.1)
    pid = int(ready.read_text())
    guard.send_signal(signal.SIGTERM)
    status = guard.wait(timeout=25)
    receipt = json.loads((result / 'disk-guard.json').read_text())
    assert status == 1 and receipt['reason'] == 'interrupted', receipt
    assert receipt.get('stop_exit') == 0, receipt
    for _ in range(50):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.1)
    else:
        raise AssertionError('workload PID still exists after scope stop')
    print('handled SIGTERM: expected receipt and workload exit observed')
finally:
    if guard.poll() is None:
        guard.kill()
        guard.wait()
    # Also attempt cleanup if the probe fails before the guard stops the scope.
    subprocess.run(['systemctl', '--user', 'stop', unit], timeout=15, check=False)
