#!/usr/bin/env python3
"""Order-balanced small-corpus scan comparison; not an admission guard."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import threading
import time

from memory_monitor import snapshot as memory_snapshot
from host_memory_monitor import snapshot as host_memory_snapshot

p = argparse.ArgumentParser()
p.add_argument('--cli', type=Path, required=True)
p.add_argument('--manifest', type=Path, required=True)
p.add_argument('--job', type=Path, required=True)
p.add_argument('--margin-gib', type=int, required=True)
p.add_argument('--blocks', type=int, choices=(1, 2), default=1, help='balanced four-arm blocks')
a = p.parse_args()
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
job = a.job.resolve(strict=True)
if not job.is_relative_to(root / 'jobs') or list(job.iterdir()) or a.margin_gib < 1:
    p.error('empty job under ZEO_ROOT/jobs and positive margin required')
source = a.manifest.resolve(strict=True)
rows = source.read_text(encoding='utf-8').splitlines()
if not 1 <= len(rows) <= 1000:
    p.error('comparison accepts 1–1000 rows')
total = 0
for row in rows:
    fields = row.split('\t')
    if len(fields) != 5:
        p.error('malformed manifest')
    data = Path(fields[2]).resolve(strict=True)
    if not data.is_relative_to(root / 'jobs') or not data.is_file():
        p.error('payload must be a regular file under ZEO_ROOT/jobs')
    b = data.read_bytes()
    if len(b) > 1_000_000 or hashlib.sha256(b).hexdigest() != fields[1]:
        p.error('payload size or digest mismatch')
    total += len(b)
order = ['monitored', 'unmonitored', 'unmonitored', 'monitored']
if a.blocks == 2:
    order += ['unmonitored', 'monitored', 'monitored', 'unmonitored']
(job/'inputs.json').write_text(json.dumps({'manifest_sha256':hashlib.sha256(source.read_bytes()).hexdigest(), 'rows':len(rows), 'payload_bytes':total, 'cli_sha256':hashlib.sha256(a.cli.read_bytes()).hexdigest(), 'order':order}, sort_keys=True)+'\n')

def allocation(path):
    size = 0
    for base, dirs, files in os.walk(path):
        for name in dirs + files:
            try:
                size += (Path(base)/name).lstat().st_blocks * 512
            except FileNotFoundError:
                pass
    return size

for i, mode in enumerate(order):
    arm = job / f'arm-{i}'
    arm.mkdir()
    store = arm / 'store'
    for phase, cmd in (('ingest', [a.cli, 'mem', 'put-many', '--manifest', source, '--store', store]), ('reindex', [a.cli, 'mem', 'reindex', '--store', store])):
        label = f'{i}-{mode}-{phase}'
        guard = [sys.executable, str(Path(__file__).with_name('space-guard.py')), '--path', str(job), '--margin-gib', str(a.margin_gib), '--', '/usr/bin/time', '-l', '-o', str(job/(label+'.time')), *map(str,cmd)]
        stop = threading.Event(); samples = []; errors = []
        def monitor():
            try:
                while not stop.is_set():
                    start = time.monotonic_ns()
                    allocated = allocation(arm)
                    free = shutil.disk_usage(job).free
                    memory = memory_snapshot()
                    host_memory = host_memory_snapshot()
                    samples.append({'scan_ns':time.monotonic_ns()-start, 'allocated_bytes':allocated, 'free_bytes':free, 'process_tree':memory, 'host_memory':host_memory})
                    stop.wait(.25)
            except Exception as exc:
                errors.append(repr(exc))
        thread = threading.Thread(target=monitor) if mode == 'monitored' else None
        if thread: thread.start()
        start = time.monotonic_ns()
        try:
            with (job/(label+'.stdout')).open('xb') as out, (job/(label+'.stderr')).open('xb') as err:
                result = subprocess.run(guard, stdout=out, stderr=err, check=False)
        finally:
            stop.set()
            if thread: thread.join()
        receipt = {'mode':mode, 'phase':phase, 'elapsed_ns':time.monotonic_ns()-start, 'exit':result.returncode, 'samples':samples, 'errors':errors}
        (job/(label+'.json')).write_text(json.dumps(receipt, sort_keys=True)+'\n')
        if result.returncode or errors or (thread and not samples):
            raise SystemExit(f'{label}: phase or monitor failed')
print('PASS: comparison only; not an engine sizing result')
