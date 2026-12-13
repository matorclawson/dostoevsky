#!/usr/bin/env python3
"""Shared guarded sizing phases; large-run admission is not implemented."""
import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import threading
import time

from memory_monitor import snapshot as memory_snapshot
from host_memory_monitor import snapshot as host_memory_snapshot

p = argparse.ArgumentParser()
p.add_argument('--protocol', choices=('smoke', 'full'), required=True)
p.add_argument('--cli', type=Path, required=True)
p.add_argument('--reopen-probe', type=Path)
p.add_argument('--build-dir', type=Path)
p.add_argument('--source-commit')
p.add_argument('--source-tree')
p.add_argument('--sizes', type=Path, required=True)
p.add_argument('--records', type=int, required=True)
p.add_argument('--job', type=Path, required=True)
p.add_argument('--margin-gib', type=int, required=True)
p.add_argument('--content', choices=('zero', 'text'), default='zero')
p.add_argument('--no-disk-monitor', action='store_true', help='comparison smoke only; space guard remains active')
a = p.parse_args()
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
job = a.job.resolve(strict=True)
if not job.is_relative_to(root / 'jobs') or not 1 <= a.records <= 1000 or a.margin_gib < 1:
    p.error('job must be under ZEO_ROOT/jobs; both protocols are capped at 1–1000 records until large-run admission is implemented')
if a.protocol == 'full' and (a.no_disk_monitor or a.reopen_probe is None or a.build_dir is None or not a.source_commit or not a.source_tree):
    p.error('full protocol requires monitoring, a reopen probe and pinned build, commit and tree')
if list(job.iterdir()):
    p.error('job directory must be empty')
here = Path(__file__).resolve().parent
cli = a.cli.resolve(strict=True)
sizes = a.sizes.resolve(strict=True)
probe = a.reopen_probe.resolve(strict=True) if a.reopen_probe else None
build_report = None
if a.protocol == 'full':
    result = subprocess.run([sys.executable, str(here/'verify-build.py'), '--build', str(a.build_dir), '--cli', str(cli), '--probe', str(probe), '--commit', a.source_commit, '--tree', a.source_tree], capture_output=True, text=True)
    if result.returncode:
        p.error('build verification failed: ' + result.stderr.strip())
    build_report = result.stdout
store, inputs = job / 'store', job / 'inputs'

def allocated(path):
    total = 0
    for base, dirs, files in os.walk(path):
        for name in dirs + files:
            try:
                total += (Path(base)/name).lstat().st_blocks * 512
            except FileNotFoundError:
                # A concurrent rename or deletion makes this sample approximate.
                continue
    return total

def phase(name, command):
    before_free = shutil.disk_usage(job).free
    before_allocated = allocated(job)
    # Experiment only: profile selected leaf commands, leaving the guard and
    # timing wrapper outside so they can launch and monitor the leaf.
    leaves = {'generate','ingest','snapshot-before','repeat','snapshot-after','reopen','ids','extract-ids','verify-ids','summarize-sample','reindex'}
    if name in leaves:
        command = ['/usr/bin/sandbox-exec', '-f', os.environ['LEAF_PROFILE'], *map(str, command)]
    timed = ['/usr/bin/time', '-l', '-o', str(job/(name+'.time.txt')), *map(str, command)]
    guard = [sys.executable, str(here/'space-guard.py'), '--path', str(job), '--margin-gib', str(a.margin_gib), '--', *timed]
    start = time.monotonic_ns()
    stop = threading.Event()
    samples = []
    errors = []
    def monitor():
        try:
            while not stop.is_set():
                started = time.monotonic_ns()
                job_bytes = allocated(job)
                free_bytes = shutil.disk_usage(job).free
                memory = memory_snapshot()
                host_memory = host_memory_snapshot()
                samples.append({'monotonic_ns':started, 'scan_ns':time.monotonic_ns()-started, 'allocated_bytes':job_bytes, 'free_bytes':free_bytes, 'process_tree':memory, 'host_memory':host_memory})
                stop.wait(.25)
        except Exception as exc:
            errors.append(repr(exc))
    thread = None if a.no_disk_monitor else threading.Thread(target=monitor)
    if thread is not None:
        thread.start()
    try:
        with (job/(name+'.stdout')).open('xb') as out, (job/(name+'.stderr')).open('xb') as err:
            result = subprocess.run(guard, stdout=out, stderr=err, check=False)
    finally:
        stop.set()
        if thread is not None:
            thread.join()
    (job/(name+'.disk-samples.json')).write_text(json.dumps({'interval_seconds':.25, 'samples':samples, 'errors':errors}, sort_keys=True)+'\n')
    if errors or (not a.no_disk_monitor and not samples):
        raise SystemExit(f'{name}: disk monitoring failed: {errors}')
    receipt = {'phase':name, 'command':guard, 'exit':result.returncode, 'elapsed_ns':time.monotonic_ns()-start, 'free_before':before_free, 'free_after':shutil.disk_usage(job).free, 'job_allocated_before':before_allocated, 'job_allocated_after':allocated(job)}
    (job/(name+'.receipt.json')).write_text(json.dumps(receipt, sort_keys=True)+'\n')
    if result.returncode:
        raise SystemExit(f'{name} failed: {result.returncode}')

if build_report is not None:
    (job/'build-receipt.json').write_text(build_report)
(job/'inputs.json').write_text(json.dumps({'cli':str(cli), 'cli_sha256':hashlib.sha256(cli.read_bytes()).hexdigest(), 'sizes':str(sizes), 'sizes_sha256':hashlib.sha256(sizes.read_bytes()).hexdigest(), 'records':a.records, 'protocol':a.protocol, 'content':a.content, 'disk_monitor':not a.no_disk_monitor, 'process_memory_monitor':not a.no_disk_monitor, 'host_memory_monitor':not a.no_disk_monitor, 'reopen_probe_sha256':hashlib.sha256(probe.read_bytes()).hexdigest() if probe else None, 'source_commit':a.source_commit, 'source_tree':a.source_tree, 'build_receipt_sha256':hashlib.sha256(build_report.encode()).hexdigest() if build_report else None}, sort_keys=True)+'\n')
if a.protocol == 'full':
    phase('host-before', [sys.executable, here/'host-evidence.py', '--path', job])
phase('generate', [sys.executable, here/'make-inputs.py', '--sizes', sizes, '--records', a.records, '--output', inputs, '--content', a.content])
phase('ingest', [cli, 'mem', 'put-many', '--manifest', inputs/'manifest.tsv', '--store', store])
phase('snapshot-before', [cli, 'mem', 'snapshot', '--store', store])
phase('repeat', [cli, 'mem', 'put-many', '--manifest', inputs/'manifest.tsv', '--store', store])
phase('snapshot-after', [cli, 'mem', 'snapshot', '--store', store])
def snapshot(name):
    lines = (job/(name+'.stdout')).read_text().splitlines()
    values = [line for line in lines if ':' in line and line.split(':', 1)[0].isdigit()]
    if len(values) != 1:
        raise SystemExit('expected one snapshot token')
    return values[0]
if snapshot('snapshot-before') != snapshot('snapshot-after'):
    raise SystemExit('snapshot changed after repeat ingest')
if a.protocol == 'full':
    phase('reopen', [probe, store])
phase('ids', [cli, 'mem', 'ids', '--prefix', 'sizing/fixture/', '--store', store])
# Extraction is a completed child phase, so its allocations cannot overlap the verifier.
phase('extract-ids', [sys.executable, here/'extract-ids.py', job/'ids.stdout', job/'ids.json'])
phase('verify-ids', [sys.executable, here/'verify-ids.py', '--manifest', inputs/'manifest.tsv', '--ids', job/'ids.json', '--records', a.records])
phase('verify-sample', [sys.executable, here/'verify-sample.py', '--cli', cli, '--store', store, '--manifest', inputs/'manifest.tsv', '--records', a.records])
phase('summarize-sample', [sys.executable, here/'summarize-sample.py', job/'verify-sample.stdout', '--records', a.records])
phase('reindex', [cli, 'mem', 'reindex', '--store', store])
if a.protocol == 'full':
    phase('host-after', [sys.executable, here/'host-evidence.py', '--path', job])
# Enumerate regular files without following symlinks; report logical and allocated
# bytes by location and suffix. Snapshot, not peak allocation during a phase.
kinds = {}
for base, dirs, files in os.walk(job, followlinks=False):
    for name in files:
        path = Path(base)/name
        if path.is_symlink():
            raise SystemExit(f'unexpected symlink: {path}')
        rel = path.relative_to(job)
        area = rel.parts[0] if len(rel.parts) > 1 else 'receipts'
        if area == 'store':
            parts = rel.parts[1:]
            if parts[0] == '.dostoevsky-memory':
                kind = 'store:memory-index-and-staging'
            elif parts[0] == 'segments' and path.suffix == '.log':
                kind = 'store:segment-log'
            elif parts[0] == 'segments' and path.suffix == '.idx':
                kind = 'store:segment-index'
            elif parts[0] == 'segments':
                kind = 'store:segment-metadata-other'
            elif parts[0] == 'journal.v1':
                kind = 'store:journal'
            elif parts[0] == 'journal.lock':
                kind = 'store:lock'
            else:
                kind = 'store:other'
        else:
            kind = area + ':' + (path.suffix or '[no suffix]')
        stat = path.stat()
        row = kinds.setdefault(kind, {'files':0, 'logical_bytes':0, 'allocated_bytes':0})
        row['files'] += 1
        row['logical_bytes'] += stat.st_size
        row['allocated_bytes'] += stat.st_blocks * 512
(job/'disk-by-kind.json').write_text(json.dumps(kinds, sort_keys=True, indent=2)+'\n')
if not a.no_disk_monitor:
    digest = json.loads((job/'inputs.json').read_text())['cli_sha256']
    with (job/'evidence-check.stdout').open('xb') as out, (job/'evidence-check.stderr').open('xb') as err:
        result = subprocess.run([sys.executable, str(here/'validate-evidence.py'), str(job), '--records', str(a.records), '--cli-sha256', digest, '--require-memory'], stdout=out, stderr=err, check=False)
    if result.returncode:
        raise SystemExit(f'evidence check failed: {result.returncode}')
else:
    print('comparison mode: completeness check skipped because disk monitoring is disabled')
print(f'PASS: {a.protocol} rehearsal, capped at 1000 records; not a large sizing result')
