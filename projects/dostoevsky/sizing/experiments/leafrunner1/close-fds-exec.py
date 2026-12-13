#!/usr/bin/env python3
"""Start the pinned orchestration without inheriting non-stdio descriptors."""
import subprocess
import sys

if len(sys.argv) < 2:
    raise SystemExit('command required')
result = subprocess.run(sys.argv[1:], close_fds=True, check=False)
sys.exit(result.returncode if result.returncode >= 0 else 128 - result.returncode)
