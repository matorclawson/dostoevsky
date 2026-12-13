#!/usr/bin/env python3
"""Check streaming extraction across chunk boundaries and refusal of invalid framing."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

script = Path(__file__).with_name('extract-ids.py')
root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix='sizing-extract-', dir=root / 'tmp') as tmp:
    d = Path(tmp)
    source, output = d / 'source', d / 'output'
    # The JSON line and ignored status both span multiple read chunks.
    row = b'[{"id":"' + b'x' * 140000 + b'"}]\n'
    source.write_bytes(b'guard ' + b'a' * 70000 + b'\n' + row + b'guard finished\n')
    def run():
        return subprocess.run([sys.executable, str(script), str(source), str(output)], capture_output=True)
    assert run().returncode == 0
    assert output.read_bytes() == row
    output.unlink()
    for data in (b'guard only\n', b'[]\n[]\n'):
        source.write_bytes(data)
        assert run().returncode != 0
        assert not output.exists()
    source.write_bytes(b'[]\n')
    output.write_bytes(b'keep')
    assert run().returncode != 0 and output.read_bytes() == b'keep'
print('PASS: chunk boundaries, missing/duplicate arrays, existing output')
