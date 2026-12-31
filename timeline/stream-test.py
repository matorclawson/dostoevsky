from pathlib import Path
import sys,csv,json,tempfile,time,resource,subprocess
sys.path.insert(0,str(Path(__file__).resolve().parent))
from page_oracle import clear
w=csv.writer(sys.stdout);w.writerow(['records','input','seconds','children_maxrss_platform_units','archive_bytes','check'])
with tempfile.TemporaryDirectory() as tmp:
 d=Path(tmp);meta=d/'manifest';lines=d/'lines';a=d/'a';b=d/'b'
 x=dict(lanes=[dict(slug='demo',group='G',sessions=[],commits=[])],now_ts=1700000000)
 meta.write_text(json.dumps(x))
 def pack(src,out,*args,ok=True):
  start=time.monotonic()
  r=subprocess.run(['./dost-seal','pack',src,out,'--new-key',out.with_suffix('.key'),*args],capture_output=True)
  assert (r.returncode==0)==ok and out.exists()==ok,r.stderr[:200]
  return round(time.monotonic()-start,3)
 for n in [10000]+list(map(int,sys.argv[1:])):
  with lines.open('w') as f:
   for i in range(n):print(json.dumps(dict(sha=f'{i:09x}',ts=1700000000-i,subject='membership '+'sparse '*(1+i%4)+'ranked '*(i%3)+'rest '*(i%17))),file=f)
  out=d/str(n);elapsed=pack(meta,out,'--commit-lines','demo='+str(lines))
  status='built'
  if n==10000:
   x['lanes'][0]['commits']=[json.loads(r) for r in lines.read_text().splitlines()]
   a.write_text(json.dumps(x));pack(a,b)
   assert list(clear(b,d/'b.key'))==list(clear(out,d/'10000.key'))
   status='all pages equal except context'
  w.writerow([n,'commit-lines',elapsed,resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss,out.stat().st_size,status]);sys.stdout.flush()
 for i,data in enumerate(['{"ts":1,"sha":"a"}\n{"ts":2,"sha":"b"}','!' ,'x'*65537]):
  lines.write_text(data);pack(meta,d/('bad'+str(i)),'--commit-lines','demo='+str(lines),ok=False)
