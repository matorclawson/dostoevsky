import errno, json, pathlib, subprocess, sys
root = pathlib.Path(sys.argv[1])
leaf = """import json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); mode=sys.argv[2]; r={'mode':mode}
(root/'allowed'/mode).write_text('ok')
try:
 p=subprocess.run(['/usr/bin/true'],check=False,timeout=3); r.update(spawned=True,exit=p.returncode)
except OSError as e: r.update(spawned=False,errno=e.errno)
print(json.dumps(r))
"""
def run(cmd):
    p=subprocess.run(cmd, text=True, capture_output=True, timeout=5, check=False)
    return {'exit':p.returncode,'stderr':p.stderr,'data':json.loads(p.stdout) if p.stdout.strip() else None}
base=run([sys.executable,'-c',leaf,str(root),'baseline'])
restricted=run(['/usr/bin/sandbox-exec','-f',str(root/'inner.sb'),sys.executable,'-c',leaf,str(root),'restricted'])
result={'baseline':base,'restricted':restricted,'files':sorted(p.name for p in (root/'allowed').iterdir())}
print(json.dumps(result,sort_keys=True))
if not (base['exit']==0 and base['data'] and base['data'].get('spawned') and base['data'].get('exit')==0): sys.exit(1)
