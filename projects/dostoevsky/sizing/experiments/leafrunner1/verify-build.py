#!/usr/bin/env python3
"""Bind a sizing rehearsal to one recorded build; this does not prove isolation."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser()
p.add_argument('--build', type=Path, required=True)
p.add_argument('--cli', type=Path, required=True)
p.add_argument('--probe', type=Path, required=True)
p.add_argument('--commit', required=True)
p.add_argument('--tree', required=True)
a = p.parse_args()
if not all(re.fullmatch('[0-9a-f]{40}', x) for x in (a.commit, a.tree)):
    p.error('full commit and tree IDs required')
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
build = a.build.resolve(strict=True)
if not build.is_relative_to(root / 'jobs') or build.name != 'build':
    p.error('build must be a build directory under ZEO_ROOT/jobs')
source = build/'source'
cli = (source/'.dev/rust-target/release/dostoevsky').resolve(strict=True)
probe = (source/'.dev/rust-target/release/examples/sizing-reopen').resolve(strict=True)
if a.cli.resolve(strict=True) != cli or a.probe.resolve(strict=True) != probe:
    p.error('binary paths do not match build')

def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for block in iter(lambda: f.read(1024*1024), b''):
            h.update(block)
    return h.hexdigest()

def git(*args):
    return subprocess.run(['/usr/bin/git', '-C', str(source), *args], check=True, capture_output=True, text=True, timeout=30).stdout.strip()

try:
    if git('rev-parse', 'HEAD') != a.commit or git('rev-parse', 'HEAD^{tree}') != a.tree:
        raise ValueError('checked-out commit or tree mismatch')
    if git('status', '--porcelain', '--untracked-files=no'):
        raise ValueError('tracked source has changed after build')
    receipt = (build/'BUILD-INPUTS.txt').read_text()
    if f'source_commit={a.commit}\n' not in receipt or f'source_tree={a.tree}\n' not in receipt:
        raise ValueError('build input receipt mismatch')
    for name in ('source.bundle', 'vendor.tar', 'reopen-probe.rs'):
        h = digest(build.parent/name)
        if f'{h}  {name}\n' not in receipt:
            raise ValueError(f'{name} digest mismatch')
    if digest(source/'rust/crates/dostoevsky-memory/examples/sizing-reopen.rs') != digest(build.parent/'reopen-probe.rs'):
        raise ValueError('built probe source mismatch')
    binary_receipt = (build/'BINARIES.sha256').read_text()
    cli_sha, probe_sha = digest(cli), digest(probe)
    if f'{cli_sha}  {cli}\n' not in binary_receipt or f'{probe_sha}  {probe}\n' not in binary_receipt:
        raise ValueError('built artifact digest mismatch')
    report = {'source_commit':a.commit, 'source_tree':a.tree, 'cli_sha256':cli_sha, 'reopen_probe_sha256':probe_sha,
              'build_inputs_sha256':digest(build/'BUILD-INPUTS.txt'), 'build_log_sha256':digest(build/'BUILD.log'),
              'binary_receipt_sha256':digest(build/'BINARIES.sha256'), 'scope':'checked build artifacts and receipt; not capacity admission'}
except (OSError, ValueError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as exc:
    p.error(str(exc))
print(json.dumps(report, sort_keys=True))
