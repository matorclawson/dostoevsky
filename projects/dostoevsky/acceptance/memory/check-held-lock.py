import fcntl, json, os, subprocess, sys
from pathlib import Path
binary, root = sys.argv[1], Path(sys.argv[2]); packet = root/'packet'; store = root/'store'
cmd = [binary, 'mem', 'snapshot', '--store', str(store)]
def run(name):
    p = subprocess.run(cmd, capture_output=True, timeout=30)
    (packet/(name+'.stdout')).write_bytes(p.stdout)
    (packet/(name+'.stderr')).write_bytes(p.stderr)
    (packet/(name+'.command.json')).write_text(json.dumps({'args':cmd, 'exit':p.returncode})+'\n')
    return p
before = run('before'); assert before.returncode == 0
holder = subprocess.Popen([sys.executable, '-u', '-c', 'import fcntl,sys; f=open(sys.argv[1],"r+"); fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB); print("LOCKED",flush=True); sys.stdin.readline()', str(store/'journal.lock')], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
try:
    assert holder.stdout.readline() == b'LOCKED\n'
    held = run('held')
    assert held.returncode != 0, 'held store incorrectly succeeded'
    assert held.stderr.strip(), 'no refusal diagnostic'
finally:
    holder.stdin.write(b'exit\n'); holder.stdin.flush()
    out, err = holder.communicate(timeout=10)
    (packet/'holder.json').write_text(json.dumps({'exit':holder.returncode, 'stderr':err.decode(errors='replace')})+'\n')
assert holder.returncode == 0
reopened = run('reopened'); assert reopened.returncode == 0
assert reopened.stdout == before.stdout, 'snapshot changed'
print('PASS: external flock holder caused explicit CLI refusal; after holder exited snapshot reopened unchanged. Holder simulates store journal lock; not a second engine process.')
