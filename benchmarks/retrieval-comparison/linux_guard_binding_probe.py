#!/usr/bin/env python3
"""Bounded gate-only test of systemd scope lifetime binding after supervisor SIGKILL."""
import os
from pathlib import Path
import signal
import subprocess
import time

result = Path(os.environ['ZEO_RESULT'])
stage = Path(os.environ['ZEO_STAGE'])
service = stage.name + '-supervisor.service'
scope = stage.name + '-workload.scope'
ready = result / 'binding-workload.pid'

def run(*args, **kwargs):
    return subprocess.run(args, timeout=15, check=True, **kwargs)

scope_proc = None
try:
    run('systemd-run', '--user', '--quiet', '--unit=' + service,
        '--property=Type=exec', '--', '/bin/sleep', '30')
    value = run('systemctl', '--user', 'show', service, '--property=MainPID', '--value',
                capture_output=True, text=True).stdout.strip()
    supervisor_pid = int(value)
    if supervisor_pid <= 1:
        raise RuntimeError('invalid supervisor PID')
    scope_proc = subprocess.Popen([
        'systemd-run', '--user', '--scope', '--quiet', '--unit=' + scope,
        '-p', 'BindsTo=' + service, '-p', 'After=' + service,
        '-p', 'MemoryMax=128M', '-p', 'CPUQuota=25%', '--', '/bin/bash', '-c',
        'echo $$$$ > "$ZEO_RESULT/binding-workload.pid.tmp" && '
        'mv "$ZEO_RESULT/binding-workload.pid.tmp" "$ZEO_RESULT/binding-workload.pid" && exec sleep 30'])
    deadline = time.monotonic() + 10
    while not ready.exists():
        if scope_proc.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError('workload did not become ready')
        time.sleep(0.1)
    pid = int(ready.read_text())
    os.kill(pid, 0)
    os.kill(supervisor_pid, signal.SIGKILL)
    for _ in range(100):
        try:
            state = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0]
        except FileNotFoundError:
            state = 'absent'
        if state in ('Z', 'absent'):
            break
        time.sleep(0.1)
    else:
        raise RuntimeError(f'workload survived supervisor SIGKILL: state={state}')
    print(f'workload final state: {state}', flush=True)
    scope_proc.wait(timeout=15)
    print('systemd stopped bound scope after supervisor SIGKILL', flush=True)
finally:
    subprocess.run(['systemctl', '--user', 'stop', scope, service], timeout=15, check=False)
    if scope_proc is not None:
        try:
            scope_proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            scope_proc.kill()
            scope_proc.wait()
