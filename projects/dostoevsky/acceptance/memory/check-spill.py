import json, subprocess, sys
from pathlib import Path
binary, root = sys.argv[1], Path(sys.argv[2]); packet = root/'packet'; store = root/'store'
fixture = root/'synthetic-secret.txt'
markers = [b'MIIEowIBAAKCAQEAtmp', b'ghp_1234567890abcdefghij1234567890abcd', b'AKIAIOSFODNN7EXAMPLE', b'eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload', b'supersecretvalue987654']
def run(name, args):
    cmd = [binary, 'mem', *args, '--store', str(store)]
    p = subprocess.run(cmd, capture_output=True, timeout=30)
    (packet/(name+'.stdout')).write_bytes(p.stdout)
    (packet/(name+'.stderr')).write_bytes(p.stderr)
    (packet/(name+'.command.json')).write_text(json.dumps({'args':cmd, 'exit':p.returncode})+'\n')
    return p
before = run('before', ['snapshot']); assert before.returncode == 0
args = ['spill', '--tool', 'fixture', '--session', 'acceptance', '--input', str(fixture), '--threshold', '1']
refused = run('refused', args); assert refused.returncode != 0 and b'secret detected' in refused.stderr
assert all(m not in refused.stdout + refused.stderr for m in markers)
after = run('after-refusal', ['snapshot']); assert after.returncode == 0 and after.stdout == before.stdout
redacted = run('redacted', args + ['--on-secret', 'redact']); assert redacted.returncode == 0, redacted.stderr
assert all(m not in redacted.stdout + redacted.stderr for m in markers)
result = json.loads(redacted.stdout); assert result['spilled'] and result['redacted'] == 5
fetch = run('fetch', ['fetch-slice', str(result['offset'])]); assert fetch.returncode == 0, fetch.stderr
assert all(m not in fetch.stdout + fetch.stderr for m in markers)
assert b'REDACTED' in fetch.stdout
for path in store.rglob('*'):
    if path.is_file():
        data = path.read_bytes()
        assert all(m not in data for m in markers), str(path)
print('PASS: synthetic secrets refused without snapshot change; redacted spill and fetched output omit five markers; store files scanned.')
