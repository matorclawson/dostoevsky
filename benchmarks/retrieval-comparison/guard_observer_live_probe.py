#!/usr/bin/env python3
"""Gate-only observation probe; it does not authorize recovery or reuse."""
import os
import re
import subprocess
import time
import uuid

from guard_recovery_record import observe_unit, observe_cgroup_populated, recheck_unit

unit = f'dost-bench-observe-{uuid.uuid4().hex}.service'
launch_attempted = False


def systemctl(*args, check=True):
    return subprocess.run(['systemctl', '--user', *args], check=check,
                          capture_output=True, text=True, timeout=15)


def unit_object_path():
    result = subprocess.run(['busctl', '--user', 'call', 'org.freedesktop.systemd1',
                             '/org/freedesktop/systemd1', 'org.freedesktop.systemd1.Manager',
                             'GetUnit', 's', unit], check=True, capture_output=True,
                            text=True, timeout=15)
    match = re.fullmatch(r'o "(/org/freedesktop/systemd1/unit/[A-Za-z0-9_]+)"\n', result.stdout)
    if not match:
        raise ValueError('unexpected GetUnit result')
    return match.group(1)


def launch():
    subprocess.run(['systemd-run', '--user', '--quiet', '--unit=' + unit,
                    '--property=Type=exec', '--', '/bin/sleep', '60'],
                   check=True, capture_output=True, text=True, timeout=15)


try:
    try:
        observe_unit(unit)
    except (ValueError, subprocess.CalledProcessError):
        print('missing unit rejected', flush=True)
    else:
        raise RuntimeError('missing unit accepted')
    launch_attempted = True
    launch()
    first = observe_unit(unit)
    first_path = unit_object_path()
    if recheck_unit(first) != first:
        raise RuntimeError('unchanged live unit failed recheck')
    if not observe_cgroup_populated(first['cgroup']):
        raise RuntimeError('live unit cgroup unexpectedly empty')
    missing = f'dost-bench-missing-{os.getpid()}.service'
    failed_stop = systemctl('stop', missing, check=False)
    if failed_stop.returncode == 0:
        raise RuntimeError('missing unit stop unexpectedly succeeded')
    after_failure = observe_unit(unit)
    if after_failure != first or not observe_cgroup_populated(first['cgroup']):
        raise RuntimeError('live unit identity or population changed after unrelated stop failure')
    print(f'missing unit stop failed ({failed_stop.returncode}); separate unit still live with same invocation and populated cgroup', flush=True)
    systemctl('stop', unit)
    for _ in range(100):
        try:
            populated = observe_cgroup_populated(first['cgroup'])
        except FileNotFoundError:
            print('stopped unit cgroup removed; absence is not empty evidence', flush=True)
            break
        if not populated:
            print('stopped unit cgroup observed unpopulated', flush=True)
            break
        time.sleep(0.1)
    else:
        raise RuntimeError('stopped unit cgroup remains populated')
    systemctl('reset-failed', unit, check=False)
    launch()
    second = observe_unit(unit)
    second_path = unit_object_path()
    print(f'unit object path reused={first_path == second_path}', flush=True)
    if first['boot_id'] != second['boot_id'] or first['invocation_id'] == second['invocation_id']:
        raise RuntimeError('reused unit did not produce a distinct invocation')
    try:
        recheck_unit(first)
    except ValueError:
        print('recheck rejected stale identity after unit reuse', flush=True)
    else:
        raise RuntimeError('recheck accepted stale invocation')
    if recheck_unit(second) != second:
        raise RuntimeError('new invocation failed recheck')
    print('live unit observed; reuse produced a distinct invocation ID', flush=True)
finally:
    if launch_attempted:
        systemctl('stop', unit)
