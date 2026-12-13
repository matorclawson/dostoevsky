#!/usr/bin/env python3
"""Exercise the guard with a real child and simulated disk-free samples."""
import contextlib
import io
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
from unittest import mock

script = Path(__file__).with_name("space-guard.py")
root = Path(os.environ["ZEO_ROOT"]).resolve(strict=True)
children = []
real_popen = subprocess.Popen

def spawn(*args, **kwargs):
    child = real_popen(*args, **kwargs)
    children.append(child)
    return child

# Preflight is above the stop point; the first running sample falls below it.
usage = shutil._ntuple_diskusage
samples = [usage(100 * 1024**3, 40 * 1024**3, 60 * 1024**3),
           usage(100 * 1024**3, 50 * 1024**3, 50 * 1024**3)]
args = [str(script), "--path", str(root), "--floor-gib", "50", "--margin-gib", "1", "--", sys.executable, "-c", "import time; time.sleep(60)"]
with mock.patch.object(sys, "argv", args), mock.patch("shutil.disk_usage", side_effect=samples), mock.patch("subprocess.Popen", side_effect=spawn), contextlib.redirect_stdout(io.StringIO()) as output:
    try:
        runpy.run_path(str(script), run_name="__main__")
    except SystemExit as exc:
        assert exc.code == 75, exc.code
    else:
        raise AssertionError("guard did not exit")
assert len(children) == 1 and children[0].poll() is not None
assert "interrupted" in output.getvalue()
print("PASS: simulated falling space stops and reaps real child, exit 75")

# A short-lived child may exit before the first running sample. Its final
# free-space observation must still refuse success when below the threshold.
finished = mock.Mock()
finished.poll.return_value = 0
finished.returncode = 0
with mock.patch.object(sys, "argv", args), mock.patch("shutil.disk_usage", side_effect=samples), mock.patch("subprocess.Popen", return_value=finished), contextlib.redirect_stdout(io.StringIO()) as output:
    try:
        runpy.run_path(str(script), run_name="__main__")
    except SystemExit as exc:
        assert exc.code == 75, exc.code
    else:
        raise AssertionError("guard did not exit")
assert "finished-below-limit" in output.getvalue()
print("PASS: final below-threshold sample refuses a completed child, exit 75")
