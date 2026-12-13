#!/usr/bin/env python3
"""Gate-only prototype of the real guard bound to its supervisor service."""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument('mode', choices=('normal', 'kill', 'descendants', 'floor', 'sample-error', 'stop-error', 'startup-error', 'receipt-error', 'supervisor-error'))
mode = parser.parse_args().mode
stage = Path(os.environ['ZEO_STAGE'])
result = Path(os.environ['ZEO_RESULT'])
service = stage.name + '-supervisor.service'
scope = stage.name + '.scope'
ready = result / 'bound-workload.pid'
workload = "import os,time;open(os.environ['ZEO_RESULT']+'/bound-workload.pid','w').write(str(os.getpid()));time.sleep(" + ('1' if mode == 'normal' else '30') + ')'
if mode == 'descendants':
    child = ("import os,subprocess,time; "
             "p=subprocess.Popen(['/bin/sleep','30']); "
             "open(os.environ['ZEO_RESULT']+'/bound-grandchild.pid','w').write(str(p.pid)); "
             "open(os.environ['ZEO_RESULT']+'/bound-child.pid','w').write(str(os.getpid())); time.sleep(30)")
    workload = ("import os,subprocess,time; "
                + "subprocess.Popen(['/usr/bin/python3','-c'," + repr(child) + "]); "
                + "open(os.environ['ZEO_RESULT']+'/bound-workload.pid','w').write(str(os.getpid())); time.sleep(30)")
service_proc = None
try:
    if mode in ('floor', 'sample-error', 'stop-error'):
        service_proc = subprocess.Popen([
            'systemd-run', '--user', '--quiet', '--wait', '--unit=' + service,
            '--property=Type=exec', '--working-directory=' + str(stage),
            '--setenv=ZEO_STAGE=' + str(stage), '--setenv=ZEO_RESULT=' + str(result),
            '--', '/usr/bin/python3', str(stage / 'input/linux_disk_guard_breach_probe.py'),
            '--bind-service', '--mode', mode])
        if service_proc.wait(timeout=45) != 0:
            raise RuntimeError('bound failure probe failed')
        print('bound ' + mode + ' probe passed', flush=True)
    elif mode == 'supervisor-error':
        service_proc = subprocess.Popen([
            'systemd-run', '--user', '--quiet', '--wait', '--unit=' + service,
            '--property=Type=exec', '--working-directory=' + str(stage),
            '--setenv=ZEO_STAGE=' + str(stage), '--setenv=ZEO_RESULT=' + str(result),
            '--', str(stage / 'no-such-supervisor')])
        if service_proc.wait(timeout=30) == 0 or (result / 'disk-guard.json').exists():
            raise RuntimeError('missing supervisor did not fail without a guard receipt')
        (result / 'supervisor-error-observed.txt').write_text(
            'missing supervisor executable: service failed and no guard receipt exists\n')
        print('missing supervisor executable: expected failure observed', flush=True)
    elif mode in ('startup-error', 'receipt-error'):
        command = ([str(stage / 'no-such-executable')] if mode == 'startup-error' else
                   ['/usr/bin/python3', '-c',
                    "import os; os.mkdir(os.path.join(os.environ['ZEO_RESULT'], 'disk-guard.json'))"])
        service_proc = subprocess.Popen([
            'systemd-run', '--user', '--quiet', '--wait', '--unit=' + service,
            '--property=Type=exec', '--working-directory=' + str(stage),
            '--setenv=ZEO_STAGE=' + str(stage), '--setenv=ZEO_RESULT=' + str(result),
            '--', '/usr/bin/python3', str(stage / 'input/linux_scoped_disk_guard.py'),
            '--bind-service', '--min-free-mib', '10240', '--interval-seconds', '0.2',
            '--memory-mib', '128', '--cpu-percent', '25', '--', *command])
        if service_proc.wait(timeout=30) == 0:
            raise RuntimeError('guard service unexpectedly succeeded')
        receipt_path = result / 'disk-guard.json'
        if mode == 'startup-error':
            receipt = json.loads(receipt_path.read_text())
            if (receipt.get('status') != 'failed' or receipt.get('reason') != 'command_failed'
                    or not isinstance(receipt.get('command_exit'), int) or receipt['command_exit'] == 0):
                raise RuntimeError('unexpected startup failure receipt: ' + str(receipt))
            print('missing workload executable: expected failure receipt observed', flush=True)
        else:
            if not receipt_path.is_dir():
                raise RuntimeError('expected receipt obstruction is missing')
            receipt_path.rmdir()
            (result / 'receipt-error-observed.txt').write_text(
                'guard service failed; receipt path was a directory and no receipt was written\n')
            print('receipt write obstruction: service failed without a receipt', flush=True)
    else:
        service_proc = subprocess.Popen([
            'systemd-run', '--user', '--quiet', '--wait', '--unit=' + service,
            '--property=Type=exec', '--working-directory=' + str(stage),
            '--setenv=ZEO_STAGE=' + str(stage), '--setenv=ZEO_RESULT=' + str(result),
            '--', '/usr/bin/python3', str(stage / 'input/linux_scoped_disk_guard.py'),
            '--bind-service', '--min-free-mib', '10240', '--interval-seconds', '0.2',
            '--memory-mib', '128', '--cpu-percent', '25', '--',
            '/usr/bin/python3', '-c', workload])
        deadline = time.monotonic() + 15
        while not ready.exists() or not ready.read_text().strip():
            if service_proc.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError('guard workload did not become ready')
            time.sleep(0.1)
        markers = [ready]
        if mode == 'descendants':
            markers += [result / 'bound-child.pid', result / 'bound-grandchild.pid']
        for marker in markers:
            while not marker.exists() or not marker.read_text().strip():
                if service_proc.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('descendant did not become ready')
                time.sleep(0.1)
        pids = [int(marker.read_text()) for marker in markers]
        if mode == 'normal':
            if service_proc.wait(timeout=20) != 0:
                raise RuntimeError('guard service failed')
            receipt = json.loads((result / 'disk-guard.json').read_text())
            if receipt['status'] != 'passed' or receipt['reason'] != 'completed':
                raise RuntimeError(str(receipt))
            print('normal service and guard receipt passed', flush=True)
        else:
            value = subprocess.run(['systemctl', '--user', 'show', service, '--property=MainPID', '--value'],
                                   check=True, timeout=10, capture_output=True, text=True).stdout.strip()
            supervisor = int(value)
            if supervisor <= 1:
                raise RuntimeError('invalid guard PID')
            os.kill(supervisor, signal.SIGKILL)
            for _ in range(100):
                states = []
                for pid in pids:
                    try:
                        state = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0]
                    except FileNotFoundError:
                        state = 'absent'
                    states.append(state)
                if all(state in ('Z', 'absent') for state in states):
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError(f'workload or descendant survived guard SIGKILL: {states}')
            service_proc.wait(timeout=15)
            if (result / 'disk-guard.json').exists():
                raise RuntimeError('unexpected completed receipt after guard SIGKILL')
            print(f'actual guard killed; bound workload states={states}; no guard receipt', flush=True)
finally:
    try:
        # A failed stop is not evidence that the units or their cgroups are empty.
        # Propagate failures even if the probe body appeared to pass.
        subprocess.run(['systemctl', '--user', 'stop', scope, service], timeout=15, check=True)
    finally:
        if service_proc is not None:
            try:
                service_proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                service_proc.kill()
                service_proc.wait()
