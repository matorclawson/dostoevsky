#!/usr/bin/env python3
"""Simulate falling space after a real child and grandchild are ready."""
import contextlib
import io
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
from unittest import mock

root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
script = Path(__file__).with_name('space-guard.py')
scratch = Path(os.environ.get('GUARD_TEST_DIR', root/'tmp')).resolve(strict=True)
assert scratch.is_relative_to(root)
with tempfile.TemporaryDirectory(prefix='guard-tree-', dir=scratch) as tmp:
    d = Path(tmp); ready = d/'ready'; terminated = d/'terminated'
    grandchild = 'import pathlib,signal,sys,time; signal.signal(signal.SIGTERM,lambda s,f:(pathlib.Path(sys.argv[2]).write_text("term"),sys.exit(0))); pathlib.Path(sys.argv[1]).write_text("ready"); time.sleep(60)'
    parent = 'import subprocess,sys,time; subprocess.Popen([sys.executable,"-c",sys.argv[1],sys.argv[2],sys.argv[3]]); time.sleep(60)'
    usage = shutil._ntuple_diskusage
    calls = 0
    def free(_):
        global calls
        calls += 1
        if calls == 1:
            return usage(100*1024**3, 40*1024**3, 60*1024**3)
        deadline = time.monotonic()+10
        while not ready.exists() and time.monotonic()<deadline:
            time.sleep(.01)
        assert ready.exists(), 'grandchild did not start'
        return usage(100*1024**3, 50*1024**3, 50*1024**3)
    args = [str(script), '--path', str(root), '--margin-gib', '1', '--', sys.executable, '-c', parent, grandchild, str(ready), str(terminated)]
    with mock.patch.object(sys, 'argv', args), mock.patch('shutil.disk_usage', side_effect=free), contextlib.redirect_stdout(io.StringIO()) as output:
        try: runpy.run_path(str(script), run_name='__main__')
        except SystemExit as exc: assert exc.code == 75
        else: raise AssertionError('guard did not interrupt')
    deadline = time.monotonic()+10
    while not terminated.exists() and time.monotonic()<deadline: time.sleep(.01)
    assert terminated.read_text() == 'term', 'grandchild did not receive SIGTERM'
    assert 'interrupted' in output.getvalue()
print('PASS: simulated low space signalled real child process group including grandchild')
