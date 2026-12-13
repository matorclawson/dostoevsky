#!/usr/bin/env python3
"""Gate-only timeout and unit-reuse observations; never authorizes recovery."""
import os
import subprocess
import time

from guard_recovery_record import observe_cgroup_populated, observe_unit

unit = f'dost-bench-timeout-{os.getpid()}.service'


def ctl(*args, timeout=20, check=True):
    return subprocess.run(['systemctl', '--user', *args], check=check,
                          capture_output=True, text=True, timeout=timeout)


def launch(slow_stop=False):
    args = ['systemd-run', '--user', '--quiet', '--unit=' + unit,
            '--property=Type=exec']
    if slow_stop:
        args += ['--property=ExecStop=/bin/sleep 8', '--property=TimeoutStopSec=15']
    subprocess.run(args + ['--', '/bin/sleep', '60'], check=True,
                   capture_output=True, text=True, timeout=15)


try:
    launch(slow_stop=True)
    first = observe_unit(unit)
    assert observe_cgroup_populated(first['cgroup'])
    try:
        ctl('stop', unit, timeout=1)
    except subprocess.TimeoutExpired:
        print('stop client timed out while targeting live unit', flush=True)
    else:
        raise RuntimeError('stop completed before the intended timeout')
    after = observe_unit(unit)
    if after != first or not observe_cgroup_populated(first['cgroup']):
        raise RuntimeError('unit identity or population changed during delayed stop')
    print('same invocation remains populated after client timeout', flush=True)
    # The manager may continue its already queued stop after the client exits.
    for _ in range(150):
        state = ctl('is-active', unit, check=False).stdout.strip()
        if state in ('inactive', 'failed', 'unknown'):
            break
        time.sleep(.1)
    else:
        raise RuntimeError('delayed stop did not finish')
    ctl('reset-failed', unit, check=False)
    launch()
    second = observe_unit(unit)
    if first['boot_id'] != second['boot_id'] or first['invocation_id'] == second['invocation_id']:
        raise RuntimeError('unit reuse did not change invocation')
    print('stale invocation differs after unit name reuse', flush=True)
finally:
    ctl('stop', unit, check=False, timeout=25)
