#!/usr/bin/env python3
"""Observe a conflicting stop against a live transient unit under the gate."""
import os
import subprocess
import time

from guard_recovery_record import observe_cgroup_populated, observe_unit

unit = f'dost-bench-conflict-{os.getpid()}.service'


def ctl(*args, check=True, timeout=25):
    return subprocess.run(['systemctl', '--user', *args], check=check,
                          capture_output=True, text=True, timeout=timeout)


try:
    subprocess.run(['systemd-run', '--user', '--quiet', '--unit=' + unit,
                    '--property=Type=exec', '--property=ExecStop=/bin/sleep 8',
                    '--property=TimeoutStopSec=15', '--', '/bin/sleep', '60'],
                   check=True, capture_output=True, text=True, timeout=15)
    first = observe_unit(unit)
    if not observe_cgroup_populated(first['cgroup']):
        raise RuntimeError('unit not populated')
    ctl('restart', '--no-block', unit)
    for _ in range(100):
        state = ctl('show', unit, '--property=ActiveState', '--value').stdout.strip()
        if state == 'deactivating':
            break
        time.sleep(.05)
    else:
        raise RuntimeError('restart did not reach delayed stop')
    result = ctl('stop', '--job-mode=fail', unit, check=False)
    print(f'conflicting stop exit={result.returncode}; stderr={result.stderr.strip()}', flush=True)
    current = observe_unit(unit)
    populated = observe_cgroup_populated(current['cgroup'])
    print(f'identity unchanged={current == first}; cgroup populated={populated}', flush=True)
    if result.returncode == 0 or current != first or not populated:
        raise RuntimeError('expected failed stop and same live invocation')
    print('stop failure did not establish cleanup', flush=True)
finally:
    # Replace the outstanding restart so it cannot relaunch after the probe.
    ctl('stop', '--job-mode=replace', unit, check=False, timeout=25)
