#!/usr/bin/env python3
"""Experimental gate-job supervisor; not yet approved for measured workloads."""
import argparse
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--min-free-mib', type=int, required=True)
    parser.add_argument('--interval-seconds', type=float, default=1.0)
    parser.add_argument('--memory-mib', type=int, required=True)
    parser.add_argument('--cpu-percent', type=int, required=True)
    parser.add_argument('--bind-service', action='store_true',
                        help='experimental: bind scope to this stage supervisor service')
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.command and args.command[0] == '--':
        args.command.pop(0)
    if (not args.command or args.min_free_mib < 10240 or not 0.1 <= args.interval_seconds <= 5
            or not 1 <= args.memory_mib <= 3072 or not 1 <= args.cpu_percent <= 200):
        parser.error('invalid command, floor, interval or resource limits')
    stage = Path(os.environ['ZEO_STAGE']).resolve(strict=True)
    result = Path(os.environ['ZEO_RESULT']).resolve(strict=True)
    result_root = (stage / 'result').resolve(strict=True)
    if result != result_root and result_root not in result.parents:
        raise ValueError('result directory must be under the runner result directory')
    if os.stat(stage).st_dev != os.stat(result).st_dev:
        raise ValueError('stage and monitored result are on different filesystems')
    unit = stage.name + '.scope'
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]{0,180}\.scope', unit):
        raise ValueError('unsafe scope name')
    binding = []
    if args.bind_service:
        service = stage.name + '-supervisor.service'
        cgroups = Path('/proc/self/cgroup').read_text().splitlines()
        if not any(line.split(':', 2)[-1].endswith('/' + service) for line in cgroups):
            raise RuntimeError('guard is not running in its expected supervisor service')
        binding = ['-p', 'BindsTo=' + service, '-p', 'After=' + service]
    receipt_path = result / 'disk-guard.json'
    samples_path = result / 'disk-guard-samples.jsonl'
    if receipt_path.exists() or samples_path.exists():
        raise FileExistsError('guard output already exists')
    receipt = {'status': 'failed', 'reason': 'initializing', 'unit': unit,
               'floor_bytes': args.min_free_mib * 1024 * 1024,
               'interval_seconds': args.interval_seconds, 'memory_mib': args.memory_mib,
               'cpu_percent': args.cpu_percent, 'command': args.command}
    process = None
    interrupted = []
    def on_signal(signum, _frame):
        interrupted.append(signum)
    for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(signum, on_signal)
    try:
        with samples_path.open('x', encoding='utf-8') as samples:
            def sample():
                fs = os.statvfs(result)
                free = fs.f_bavail * fs.f_frsize
                samples.write(json.dumps({'monotonic_ns': time.monotonic_ns(), 'free_bytes': free}) + '\n')
                samples.flush()
                if free < receipt['floor_bytes']:
                    raise RuntimeError('disk_floor')
            sample()  # Refuse before starting a command if the floor is already crossed.
            if interrupted:
                raise RuntimeError('interrupted')
            process = subprocess.Popen([
                'systemd-run', '--user', '--scope', '--quiet', '--unit=' + unit,
                '-p', f'MemoryMax={args.memory_mib}M', '-p', f'CPUQuota={args.cpu_percent}%',
                *binding, '--', *args.command], stdin=subprocess.DEVNULL)
            receipt['reason'] = 'running'
            while process.poll() is None:
                if interrupted:
                    raise RuntimeError('interrupted')
                sample()
                time.sleep(args.interval_seconds)
            receipt['command_exit'] = process.returncode
            sample()
            if interrupted:
                raise RuntimeError('interrupted')
            if process.returncode != 0:
                raise RuntimeError('command_failed')
            receipt.update(status='passed', reason='completed')
    except Exception as exc:
        receipt['reason'] = str(exc)
    finally:
        if process is not None and process.poll() is None:
            try:
                stopped = subprocess.run(['systemctl', '--user', 'stop', unit], timeout=15, check=False)
                receipt['stop_exit'] = stopped.returncode
                if stopped.returncode:
                    receipt.update(status='failed', reason='scope_stop_failed')
                try:
                    receipt['command_exit'] = process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    receipt.update(status='failed', reason='scope_stop_timeout')
            except (OSError, subprocess.TimeoutExpired) as exc:
                receipt.update(status='failed', reason='scope_stop_error', stop_error=str(exc))
        with receipt_path.open('x', encoding='utf-8') as out:
            json.dump(receipt, out, sort_keys=True, indent=2)
            out.write('\n')
    return 0 if receipt['status'] == 'passed' else 1


if __name__ == '__main__':
    sys.exit(main())
