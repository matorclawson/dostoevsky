#!/usr/bin/env python3
"""Sample host and process memory over a whole capped orchestration."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import time

from host_memory_monitor import snapshot as host_snapshot
from memory_monitor import snapshot as tree_snapshot

p = argparse.ArgumentParser()
p.add_argument('--job', type=Path, required=True)
p.add_argument('command', nargs=argparse.REMAINDER)
a = p.parse_args()
command = a.command[1:] if a.command[:1] == ['--'] else a.command
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
job = a.job.resolve(strict=True)
if not command or not job.is_relative_to(root/'jobs'):
    p.error('command and job under ZEO_ROOT/jobs required')
stop = threading.Event()
state = {'samples':0, 'min_free_percent':None, 'max_swap_used_bytes':0, 'max_tree_rss_bytes':0, 'error':None}

def monitor():
    try:
        with (job/'orchestration-memory.jsonl').open('x') as stream:
            while not stop.is_set():
                started = time.monotonic_ns()
                tree, host = tree_snapshot(), host_snapshot()
                row = {'monotonic_ns':started, 'scan_ns':time.monotonic_ns()-started, 'process_tree':tree, 'host_memory':host}
                stream.write(json.dumps(row, sort_keys=True)+'\n'); stream.flush()
                state['samples'] += 1
                state['min_free_percent'] = host['free_percent'] if state['min_free_percent'] is None else min(state['min_free_percent'], host['free_percent'])
                state['max_swap_used_bytes'] = max(state['max_swap_used_bytes'], host['swap_used_bytes'])
                state['max_tree_rss_bytes'] = max(state['max_tree_rss_bytes'], tree['rss_bytes'])
                stop.wait(.25)
    except Exception as exc:
        state['error'] = repr(exc)

thread = threading.Thread(target=monitor)
thread.start()
start = time.monotonic_ns()
try:
    result = subprocess.run(command, check=False)
finally:
    stop.set()
    thread.join()
state.update({'elapsed_ns':time.monotonic_ns()-start, 'command_exit':result.returncode, 'scope':'sampled; not a host peak or capacity admission'})
(job/'orchestration-observation.json').write_text(json.dumps(state, sort_keys=True)+'\n')
if state['error'] or not state['samples']:
    raise SystemExit('orchestration memory monitor failed')
sys.exit(result.returncode if result.returncode >= 0 else 128-result.returncode)
