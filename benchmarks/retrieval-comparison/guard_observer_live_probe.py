#!/usr/bin/env python3
"""Gate-only observation probe; it does not authorize recovery or reuse."""
import os
import subprocess

from guard_recovery_record import observe_unit

unit = f'dost-bench-observe-{os.getpid()}.service'


def systemctl(*args, check=True):
    return subprocess.run(['systemctl', '--user', *args], check=check,
                          capture_output=True, text=True, timeout=15)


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
    launch()
    first = observe_unit(unit)
    systemctl('stop', unit)
    systemctl('reset-failed', unit, check=False)
    launch()
    second = observe_unit(unit)
    if first['boot_id'] != second['boot_id'] or first['invocation_id'] == second['invocation_id']:
        raise RuntimeError('reused unit did not produce a distinct invocation')
    print('live unit observed; reuse produced a distinct invocation ID', flush=True)
finally:
    systemctl('stop', unit)
