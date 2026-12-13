#!/usr/bin/env python3
"""Check sizing phase evidence for internal completeness, not capacity admission."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

p = argparse.ArgumentParser()
p.add_argument('result', type=Path)
p.add_argument('--records', type=int, required=True)
p.add_argument('--cli-sha256', required=True)
p.add_argument('--require-memory', action='store_true')
a = p.parse_args()
if a.records < 1 or not re.fullmatch('[0-9a-f]{64}', a.cli_sha256):
    p.error('positive record count and lowercase SHA-256 required')
r = a.result
phases = ('generate', 'ingest', 'snapshot-before', 'repeat', 'snapshot-after', 'ids', 'extract-ids', 'verify-ids', 'verify-sample', 'summarize-sample', 'reindex')

def require(condition, message):
    if not condition:
        raise ValueError(message)

def json_output(name):
    lines = (r / (name + '.stdout')).read_text().splitlines()
    rows = [json.loads(line) for line in lines if line.startswith('{')]
    require(len(rows) == 1, name + ': expected one JSON object')
    return rows[0]

try:
    inputs = json.loads((r/'inputs.json').read_text())
    require(inputs['records'] == a.records and inputs['cli_sha256'] == a.cli_sha256, 'input pin or record count mismatch')
    require(inputs.get('disk_monitor', True) is True, 'disk monitoring disabled')
    if a.require_memory:
        require(inputs.get('process_memory_monitor') is True, 'process memory monitoring disabled')
    if inputs.get('protocol') == 'full':
        require(inputs.get('host_memory_monitor') is True, 'host memory monitoring disabled')
        require(bool(re.fullmatch('[0-9a-f]{64}', inputs.get('reopen_probe_sha256') or '')), 'missing reopen probe hash')
        build_bytes = (r/'build-receipt.json').read_bytes()
        require(hashlib.sha256(build_bytes).hexdigest() == inputs.get('build_receipt_sha256'), 'build receipt hash mismatch')
        build = json.loads(build_bytes)
        require(build.get('source_commit') == inputs.get('source_commit') and build.get('source_tree') == inputs.get('source_tree') and build.get('cli_sha256') == inputs['cli_sha256'] and build.get('reopen_probe_sha256') == inputs['reopen_probe_sha256'], 'build receipt pin mismatch')
        phases = phases + ('reopen', 'host-before', 'host-after')
    for phase in phases:
        receipt = json.loads((r/(phase+'.receipt.json')).read_text())
        require(receipt['phase'] == phase and receipt['exit'] == 0 and type(receipt['elapsed_ns']) is int and receipt['elapsed_ns'] > 0, phase+': invalid receipt')
        monitoring = json.loads((r/(phase+'.disk-samples.json')).read_text())
        require(not monitoring['errors'] and bool(monitoring['samples']), phase+': missing disk samples or monitor error')
        require(all(type(s['free_bytes']) is int and s['free_bytes'] > 50*1024**3 and type(s['allocated_bytes']) is int and s['allocated_bytes'] >= 0 for s in monitoring['samples']), phase+': invalid or below-floor sample')
        if a.require_memory:
            require(all(type(s['process_tree']['rss_bytes']) is int and s['process_tree']['rss_bytes'] > 0 and type(s['process_tree']['process_count']) is int and s['process_tree']['process_count'] > 0 for s in monitoring['samples']), phase+': invalid process memory sample')
        if inputs.get('protocol') == 'full':
            require(all(type(s['host_memory']['free_percent']) is int and 0 <= s['host_memory']['free_percent'] <= 100 and type(s['host_memory']['swap_used_bytes']) is int and s['host_memory']['swap_used_bytes'] >= 0 for s in monitoring['samples']), phase+': invalid host memory sample')
        # The IDs JSON is a single potentially huge line. Inspect guard lines
        # in bounded chunks rather than loading the export into this process.
        statuses = []
        with (r/(phase+'.stdout')).open('rb') as stream:
            while True:
                chunk = stream.readline(65536)
                if not chunk:
                    break
                complete = chunk.endswith(b'\n')
                if complete:
                    m = re.fullmatch(rb'\d+ (preflight|finished) available=(\d+) stop_at=(\d+)\n', chunk)
                    if m:
                        statuses.append(tuple(x.decode('ascii') for x in m.groups()))
                while not complete:
                    chunk = stream.readline(65536)
                    if not chunk:
                        break
                    complete = chunk.endswith(b'\n')
        require(len(statuses) == 2 and statuses[0][0] == 'preflight' and statuses[1][0] == 'finished' and all(int(x[1]) > int(x[2]) >= 50*1024**3 for x in statuses), phase+': guard status incomplete')
        require((r/(phase+'.time.txt')).is_file(), phase+': missing timing')
    if inputs.get('protocol') == 'full':
        for name in ('host-before', 'host-after'):
            host = json_output(name)
            require(host.get('system') == 'Darwin' and type(host.get('memory_total_bytes')) is int and host['memory_total_bytes'] > 0 and bool(host.get('vm_stat')) and bool(host.get('memory_pressure')), name+': invalid host observation')
        reopen = json_output('reopen')
        require(reopen.get('closed') is True and type(reopen.get('open_ns')) is int and reopen['open_ns'] >= 0, 'invalid reopen result')
    identity = json_output('verify-ids')
    require(identity == {'expected':a.records, 'matched':True, 'observed':a.records}, 'identity verification mismatch')
    tokens = []
    for name in ('snapshot-before','snapshot-after'):
        values = [s for s in (r/(name+'.stdout')).read_text().splitlines() if re.fullmatch(r'\d+:[0-9a-f]{64}', s)]
        require(len(values) == 1, name+': snapshot missing')
        tokens.append(values[0])
    require(tokens[0] == tokens[1], 'repeat ingest changed snapshot')
    summary = subprocess.run([sys.executable, str(Path(__file__).with_name('summarize-sample.py')), str(r/'verify-sample.stdout'), '--records', str(a.records)], capture_output=True, text=True, check=True)
    require(json.loads(summary.stdout) == json_output('summarize-sample'), 'sample summary mismatch')
    require((r/'disk-by-kind.json').is_file(), 'missing disk inventory')
except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
    p.error(str(exc))
print(json.dumps({'phase_evidence_complete':True, 'records':a.records, 'capacity_admission':False}, sort_keys=True))
