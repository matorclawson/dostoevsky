import json, os, pathlib, subprocess, sys, time
root, denied = map(pathlib.Path, sys.argv[1:])
r = {'pid':os.getpid()}
try:
    os.write(9, b'leak'); r['fd9'] = 'leaked'
except OSError as exc: r['fd9'] = exc.errno
try:
    (denied/'escape').write_text('leak'); r['outside'] = 'leaked'
except OSError as exc: r['outside'] = exc.errno
child = subprocess.Popen(['/bin/sleep','8'], start_new_session=True)
hidden = subprocess.Popen(['/bin/sleep','8'], start_new_session=True)
hidden_identity = subprocess.run([str(root/'pidinfo'),str(hidden.pid)], capture_output=True, text=True, check=True, timeout=3).stdout.strip()
# Test oracle only: the observer intentionally does not read this until cleanup.
(root/'oracle.json').write_text(json.dumps({'pid': hidden.pid, 'identity': hidden_identity}))
r['child'] = child.pid
r['child_identity'] = subprocess.run([str(root/'pidinfo'),str(child.pid)], capture_output=True, text=True, check=True, timeout=3).stdout.strip()
(root/'work.json').write_text(json.dumps(r))
time.sleep(20)
