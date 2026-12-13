import json, subprocess, sys
from pathlib import Path
binary, root = sys.argv[1], Path(sys.argv[2])
p = root / 'packet'
store = root / 'store'
def run(name, *args):
    cmd = [binary, 'mem', *args, '--store', str(store)]
    result = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    (p / (name + '.stdout')).write_bytes(result.stdout)
    (p / (name + '.stderr')).write_bytes(result.stderr)
    (p / (name + '.command.json')).write_text(json.dumps({'args':cmd,'exit':result.returncode})+'\n')
    if result.returncode: raise RuntimeError(f'{name}: exit {result.returncode}')
    return result.stdout
rows = [json.loads(line) for line in (p / 'manifest.jsonl').read_text().splitlines()]
run('reconcile-first', 'reconcile', '--manifest', str(p / 'manifest.jsonl'))
a = run('snapshot-first', 'snapshot')
run('reconcile-repeat', 'reconcile', '--manifest', str(p / 'manifest.jsonl'))
b = run('snapshot-repeat', 'snapshot')
assert a == b, 'repeat changed snapshot'
for i, row in enumerate(rows):
    actual = run(f'get-{i}', 'get', f"{row['id']}/{row['order']}")
    assert actual == Path(row['file']).read_bytes(), f'get mismatch {i}'
run('chain', 'chain', 'project/fixture/PLAN-1')
run('current', 'current', 'project/fixture/PLAN-1')
manifest = run('role-manifest', 'role-manifest', 'builder', '--task', 'fixture', '--max-bytes', '4096')
assert len(manifest) <= 4096, f'manifest size {len(manifest)}'
run('live-head', 'live-head')
run('reindex', 'reindex')
assert run('snapshot-reopened', 'snapshot') == a, 'reopened snapshot changed'
run('role-after-reindex', 'role-manifest', 'builder', '--task', 'fixture', '--max-bytes', '4096')
print('Completed CLI checks: stable repeat snapshot, seven exact gets, role byte limit, reindex and reopened snapshot. Inspect role content, offsets and current/chain independently; harness restart and copied-index recovery not covered.')
