#!/usr/bin/env python3
"""Exercise identity verifier with correct, missing, duplicate and altered data."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
script = Path(__file__).with_name('verify-ids.py')
with tempfile.TemporaryDirectory(prefix='sizing-ids-', dir=root / 'tmp') as tmp:
    d = Path(tmp)
    manifest = d / 'manifest.tsv'
    manifest.write_text('a\tsha-a\tfile-a\t1\tpath-a\nb\tsha-b\tfile-b\t1\tpath-b\n')
    ids = d / 'ids.json'
    rows = [{'id':'a', 'order':1, 'sha256':'sha-a'}, {'id':'b', 'order':1, 'sha256':'sha-b'}]
    def check(data, success):
        ids.write_text(json.dumps(data))
        result = subprocess.run([sys.executable, str(script), '--manifest', str(manifest), '--ids', str(ids), '--records', '2'], capture_output=True)
        assert (result.returncode == 0) == success, (data, result.stderr)
    check(rows, True)
    check(rows[:1], False)
    check([rows[0], rows[0]], False)
    check([rows[0], dict(rows[1], sha256='wrong')], False)
    check([rows[0], dict(rows[1], id='other')], False)
    manifest.write_text('a\tsha-a\tfile-a\t1\tpath-a\na\tsha-a\tfile-a\t1\tpath-a\n')
    check(rows, False)
print('PASS: matching, missing, duplicate, corrupt and unexpected identities')
