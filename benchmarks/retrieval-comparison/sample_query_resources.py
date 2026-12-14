#!/usr/bin/env python3
"""Run a query client while sampling service and client RSS; retain failures."""
import argparse
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import signal
import subprocess
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--service-pid', type=int, required=True)
p.add_argument('--samples', type=Path, required=True)
p.add_argument('--receipt', type=Path, required=True)
p.add_argument('--interval', type=float, default=0.25)
p.add_argument('--timeout', type=float, default=120)
p.add_argument('command', nargs=argparse.REMAINDER)
a = p.parse_args()
if a.command[:1] == ['--']:
    a.command = a.command[1:]
if not a.command or a.service_pid <= 0 or not math.isfinite(a.interval) or not 0.05 <= a.interval <= 10 or not math.isfinite(a.timeout) or a.timeout <= 0:
    p.error('invalid command, PID, interval or timeout')

def ps(pid):
    result = subprocess.run(['ps', '-p', str(pid), '-o', 'rss=', '-o', 'stat=', '-o', 'lstart='],
                            capture_output=True, text=True, timeout=5, check=True)
    text = result.stdout.strip()
    if not text:
        raise ValueError(f'process {pid} missing')
    rss, state, started = text.split(None, 2)
    return {'pid': pid, 'rss_kib': int(rss), 'state': state, 'started': started}

child = None
with a.receipt.open('x') as receipt:
    result = {'status': 'failed', 'command': a.command, 'service_pid': a.service_pid,
              'interval_seconds': a.interval, 'timeout_seconds': a.timeout,
              'started_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(),
              'boundary': 'sampled RSS of service PID and client PID, not descendants or continuous peak; sampling perturbs workload; sample start/end bound both ps calls'}
    try:
        original = ps(a.service_pid)
        with a.samples.open('x') as out:
            child = subprocess.Popen(a.command, start_new_session=True)
            result['client_pid'] = child.pid
            start = time.monotonic()
            count = 0
            while child.poll() is None:
                elapsed = time.monotonic() - start
                if elapsed >= a.timeout:
                    raise TimeoutError('client exceeded timeout')
                sample_start_ns = time.monotonic_ns()
                service = ps(a.service_pid)
                if service['started'] != original['started'] or service['state'].startswith('Z') or service['rss_kib'] <= 0:
                    raise ValueError('service identity changed or process is not live')
                try:
                    client = ps(child.pid)
                except (ValueError, subprocess.CalledProcessError):
                    if child.poll() is not None:
                        break
                    raise
                out.write(json.dumps({'elapsed_seconds': elapsed, 'sample_start_monotonic_ns': sample_start_ns,
                                      'sample_end_monotonic_ns': time.monotonic_ns(), 'service': service, 'client': client}) + '\n')
                out.flush()
                count += 1
                time.sleep(a.interval)
            exit_code = child.wait()
            service = ps(a.service_pid)
            if service['started'] != original['started'] or service['state'].startswith('Z') or service['rss_kib'] <= 0:
                raise ValueError('service identity changed or process is not live')
            result.update(client_exit_code=exit_code, samples=count, elapsed_seconds=time.monotonic()-start)
            if exit_code != 0 or count == 0:
                raise ValueError('client failed or no resource samples captured')
        result['samples_sha256'] = hashlib.sha256(a.samples.read_bytes()).hexdigest()
        result['status'] = 'verified'
    except Exception as error:
        result['error'] = f'{type(error).__name__}: {error}'
        if child and child.poll() is None:
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
        raise
    finally:
        json.dump(result, receipt, indent=2, allow_nan=False)
        receipt.write('\n')
