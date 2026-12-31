"""Independent input families. No network or fixed secrets."""
import tempfile,subprocess,json,sys
from pathlib import Path
print('shape,query,k,certified,scored,probes,rejected,exhaustive,union,seeded,extra_pages,filtered,virtual,probeRuns,parity',flush=True)
for case in ('hidden','outside','plateau','missing','saturated','zipf','wide'):
 with tempfile.TemporaryDirectory() as tmp:
  d=Path(tmp);out=d/'archive';key=d/'key';src=d/'in'
  with src.open('w') as f:
   f.write('{"lanes":[{"slug":"demo","group":"G","sessions":[],"commits":[')
   for i in range(16000):
    if case=='hidden':s='aa ab ac ad ae af alpha '+('z13 '*5 if 6400<=i<6450 else 'z13 zz zz zz zz')
    if case=='outside':s='alpha beta gamma aa ab ac ad ae af '+('z13 '*(2 if i%3 else 1))+('z2 '*(1+i%5))
    if case=='plateau':s='alpha beta gamma'
    if case=='missing':s='alpha beta '+('gamma '*(1+i%4) if i%5 else 'delta ')+('rare' if i%111==0 else '')
    if case=='saturated':s='alpha '+('beta '*(255 if i==7 else 1))+'gamma'
    if case=='zipf':s='alpha '+'beta '*(i%3)+'gamma '+' '.join('z'+str(j) for j in range(1,14) if i%j==0)
    if case=='wide':s='alpha beta gamma '+('wide '*65536 if i==1 else '')
    if i:f.write(',')
    f.write(json.dumps(dict(sha=f'{i:09x}',ts=1700000000-i,subject=s)))
   f.write(']}],"now_ts":1700000000}')
  subprocess.run(['./dost-seal','pack',src,out,'--new-key',key],check=True,stdout=subprocess.DEVNULL)
  subprocess.run(['node','stress.mjs',out,key,case],check=True)
