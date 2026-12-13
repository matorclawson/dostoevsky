import errno, json, os, subprocess, sys
r = {}
for fd in (3, 9):
    try:
        os.write(fd, b'leak')
        r[str(fd)] = 'LEAKED'
    except OSError as e:
        r[str(fd)] = e.errno
child = subprocess.run(['/usr/bin/python3', '-c', 'import os; os.write(9,b"leak")'], close_fds=False, capture_output=True)
r['child_exit'] = child.returncode
print(json.dumps(r, sort_keys=True))
sys.exit(0 if r['3'] == errno.EBADF and r['9'] == errno.EBADF and child.returncode != 0 else 1)
