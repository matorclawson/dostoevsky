import base64, json, shutil, subprocess, sys
from pathlib import Path
binary, root = sys.argv[1], Path(sys.argv[2]); packet = root / 'packet'; store = root / 'store'
def run(name, args, expected=0):
    cmd = [binary, 'mem', *args, '--store', str(store)]
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    (packet / (name+'.stdout')).write_bytes(r.stdout); (packet / (name+'.stderr')).write_bytes(r.stderr)
    (packet / (name+'.command.json')).write_text(json.dumps({'args':cmd,'exit':r.returncode})+'\n')
    assert r.returncode == expected, (name, r.returncode, r.stderr)
    return r.stdout
before = run('snapshot-before', ['snapshot'])
manifest = json.loads(run('role-before', ['role-manifest','builder','--task','fixture','--max-bytes','4096']))
assert [x['key'] for x in manifest['standing_rules']] == ['project/fixture/RULE-1']
assert [x['key'] for x in manifest['frontier']] == ['project/fixture/FRONTIER-NEW']
raw = run('fetch', ['fetch-slice','3','5'])
slices = json.loads(raw)['items']
assert isinstance(slices, list), type(slices)
for row, filename in zip(slices, ['rule.md','frontier-new.md']):
    assert base64.b64decode(row['content_base64']) == (root/'inputs'/filename).read_bytes(), filename
run('too-small', ['role-manifest','builder','--task','fixture','--max-bytes','256'], expected=2)
assert b'standing' in (packet/'too-small.stderr').read_bytes().lower()
index = store/'.dostoevsky-memory'/'index'
assert index.is_dir()
shutil.rmtree(index)
after = json.loads(run('role-rebuilt', ['role-manifest','builder','--task','fixture','--max-bytes','4096']))
assert after == manifest, 'role changed after index removal'
assert run('snapshot-after', ['snapshot']) == before
assert index.is_dir(), 'index not rebuilt'
print('PASS: exact offsets 3 and 5; too-small rule refusal; index removal on copied store, rebuild and identical role and snapshot.')
