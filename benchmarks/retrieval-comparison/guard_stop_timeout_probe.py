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
    pid_text = ctl('show', unit, '--property=MainPID', '--value').stdout.strip()
    if not pid_text.isdigit() or int(pid_text) <= 1:
        raise RuntimeError('missing main process identity')
    pid = int(pid_text)
    # Capture the start time to avoid treating a recycled PID as the original.
    def start_time():
        with open(f'/proc/{pid}/stat', encoding='ascii') as stream:
            fields = stream.read().rsplit(')', 1)[1].split()
        return fields[19]

    original_start = start_time()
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
    try:
        same_process = start_time() == original_start
    except FileNotFoundError:
        same_process = False
    if same_process:
        raise RuntimeError('original main process still exists after stop')
    try:
        populated = observe_cgroup_populated(first['cgroup'])
    except FileNotFoundError:
        print('original main process absent; cgroup removed (not empty evidence)', flush=True)
    else:
        if populated:
            raise RuntimeError('original cgroup remains populated')
        print('original main process absent; cgroup observed unpopulated', flush=True)
    ctl('reset-failed', unit, check=False)
    launch()
    second = observe_unit(unit)
    if first['boot_id'] != second['boot_id'] or first['invocation_id'] == second['invocation_id']:
        raise RuntimeError('unit reuse did not change invocation')
    print('stale invocation differs after unit name reuse', flush=True)
finally:
    # Always attempt cleanup, even if launch timed out after starting a unit.
    # A failed stop must fail the gate job, including on error paths.
    ctl('stop', unit, timeout=25)
