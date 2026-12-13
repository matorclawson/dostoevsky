import json, os, subprocess
result = {'pid': os.getpid()}
try:
    p = subprocess.run(['/usr/bin/true'], timeout=3, check=False)
    result.update(spawned=True, child_exit=p.returncode)
except OSError as exc:
    result.update(spawned=False, errno=exc.errno, error=str(exc))
print(json.dumps(result, sort_keys=True))
