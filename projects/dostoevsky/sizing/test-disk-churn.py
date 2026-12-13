#!/usr/bin/env python3
"""Exercise the runner's allocation scan while files churn in a job directory."""
import ast
import os
from pathlib import Path
import threading
import time

root = Path(os.environ['ZEO_ROOT']).resolve(strict=True)
d = Path(os.environ['CHURN_DIR']).resolve(strict=True)
assert d.is_relative_to(root/'jobs')
source = Path(__file__).with_name('sizing-runner.py').read_text()
tree = ast.parse(source)
fn = next(x for x in tree.body if isinstance(x, ast.FunctionDef) and x.name == 'allocated')
namespace = {'os':os, 'Path':Path}
exec(compile(ast.fix_missing_locations(ast.Module(body=[fn], type_ignores=[])), '<allocated>', 'exec'), namespace)
scan = namespace['allocated']; stop = threading.Event(); errors = []; counts = [0, 0]
def churn():
    i = 0
    while not stop.is_set():
        path = d/('item-'+str(i%50))
        path.write_bytes(b'x'*4096)
        path.unlink()
        i += 1
    counts[0] = i
thread = threading.Thread(target=churn); thread.start()
try:
    deadline = time.monotonic()+3
    while time.monotonic()<deadline:
        try: scan(d); counts[1] += 1
        except Exception as exc: errors.append(type(exc).__name__)
finally:
    stop.set(); thread.join()
print('writes=%d scans=%d errors=%d types=%s' % (*counts, len(errors), sorted(set(errors))))
if not all(counts) or errors: raise SystemExit(1)
