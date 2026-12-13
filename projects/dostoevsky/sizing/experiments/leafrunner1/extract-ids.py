#!/usr/bin/env python3
"""Extract the CLI's single JSON-array line without retaining it in memory."""
import argparse
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('source', type=Path)
p.add_argument('output', type=Path)
a = p.parse_args()
found = 0
with a.source.open('rb') as src, a.output.open('xb') as dst:
    while True:
        chunk = src.readline(65536)
        if not chunk:
            break
        selected = chunk.startswith(b'[')
        if selected:
            found += 1
        while True:
            if selected:
                dst.write(chunk)
            if chunk.endswith(b'\n'):
                break
            chunk = src.readline(65536)
            if not chunk:
                break
if found != 1:
    a.output.unlink()
    p.error('expected exactly one ids JSON array')
