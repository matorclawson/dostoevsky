#!/usr/bin/env python3
"""Run a sizing phase only while sampled free space stays above a safety margin.

This watchdog cannot guarantee a floor against concurrent writers or sudden large
writes. Choose a margin from measured write rates and use host admission/locking.
Exit 75 means the guard refused or interrupted the phase; retain the log.
"""
import argparse
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("--path", type=Path, required=True)
p.add_argument("--floor-gib", type=int, default=50)
p.add_argument("--margin-gib", type=int, required=True)
p.add_argument("--interval", type=float, default=1.0)
p.add_argument("command", nargs=argparse.REMAINDER)
a = p.parse_args()
command = a.command[1:] if a.command[:1] == ["--"] else a.command
if not command or a.floor_gib < 50 or a.margin_gib < 1 or not 0 < a.interval <= 1:
    p.error("command, floor >= 50 GiB, margin >= 1 GiB and interval <= 1 second required")
root = Path(os.environ["ZEO_ROOT"]).resolve(strict=True)
path = a.path.resolve(strict=True)
if not path.is_relative_to(root):
    p.error("path must be under ZEO_ROOT")
limit = (a.floor_gib + a.margin_gib) * 1024**3

def free():
    return shutil.disk_usage(path).free

def report(phase, available):
    print(f"{time.time_ns()} {phase} available={available} stop_at={limit}", flush=True)

available = free()
report("preflight", available)
if available <= limit:
    sys.exit(75)
child = subprocess.Popen(command, start_new_session=True)
try:
    while child.poll() is None:
        available = free()
        if available <= limit:
            report("interrupted", available)
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            sys.exit(75)
        try:
            child.wait(timeout=a.interval)
        except subprocess.TimeoutExpired:
            pass
except BaseException:
    if child.poll() is None:
        os.killpg(child.pid, signal.SIGKILL)
        child.wait()
    raise
available = free()
if available <= limit:
    report("finished-below-limit", available)
    sys.exit(75)
report("finished", available)
sys.exit(child.returncode if child.returncode >= 0 else 128 - child.returncode)
