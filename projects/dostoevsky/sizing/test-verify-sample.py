#!/usr/bin/env python3
"""Check sample verifier success and corruption detection against a fake CLI."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix='sizing-verify-', dir=root / 'tmp') as directory:
    d = Path(directory)
    sizes = d / 'sizes.txt'
    sizes.write_text('3\n4\n5\n6\n')
    subprocess.run([sys.executable, str(here / 'make-inputs.py'), '--sizes', str(sizes), '--records', '4', '--output', str(d / 'input')], check=True)
    fake = d / 'fake-cli'
    fake.write_text('''#!/usr/bin/env python3
import os, pathlib, sys
name = sys.argv[3].rsplit('/', 1)[0]
for line in pathlib.Path(os.environ['FIXTURE_MANIFEST']).read_text().splitlines():
    ident, digest, path, order, repo = line.split('\\t')
    if ident == name:
        sys.stdout.buffer.write(b'wrong' if os.environ.get('FIXTURE_CORRUPT') else pathlib.Path(path).read_bytes())
        sys.exit(0)
sys.exit(5)
''')
    fake.chmod(0o700)
    manifest = d / 'input' / 'manifest.tsv'
    env = dict(os.environ, FIXTURE_MANIFEST=str(manifest))
    cmd = [sys.executable, str(here / 'verify-sample.py'), '--cli', str(fake), '--store', str(d / 'store'), '--manifest', str(manifest), '--records', '4']
    good = subprocess.run(cmd, env=env, capture_output=True, text=True)
    assert good.returncode == 0, good.stderr
    rows = [json.loads(x) for x in good.stdout.splitlines()]
    assert len(rows) == 8 and all(row['ok'] for row in rows)
    assert {row['row'] for row in rows} == {0, 1, 2, 3}
    assert {row['kind'] for row in rows} == {'present', 'absent'}
    bad = subprocess.run(cmd, env=dict(env, FIXTURE_CORRUPT='1'), capture_output=True, text=True)
    assert bad.returncode == 1 and any(not json.loads(x)['ok'] for x in bad.stdout.splitlines())
    mismatch = subprocess.run(cmd[:-1] + ['5'], env=env, capture_output=True, text=True)
    assert mismatch.returncode != 0
print('PASS: fake present/absent, corrupt payload and wrong row count')
