#!/usr/bin/env python3
"""Run the smoke sizing protocol; large runs remain disabled."""
import os
from pathlib import Path
import sys

if any(arg == '--protocol' or arg.startswith('--protocol=') for arg in sys.argv[1:]):
    raise SystemExit('protocol is fixed by the entry point')
runner = Path(__file__).with_name('sizing-runner.py')
os.execv(sys.executable, [sys.executable, str(runner), '--protocol', 'smoke', *sys.argv[1:]])
