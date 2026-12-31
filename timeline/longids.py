"""Generated 40-hex IDs. No private inventory. Run in a fresh process per scale."""
from pathlib import Path
import csv,json,hashlib,sys,tempfile,subprocess,time,resource
n=int(sys.argv[1]);w=csv.writer(sys.stdout)
w.writerow(['synthetic_records','sha_chars','pack_seconds','maxrss_platform_units','archive_bytes'])
with tempfile.TemporaryDirectory() as t:
 d=Path(t)
 (d/'in').write_text(json.dumps(dict(now_ts=1800000000,lanes=[dict(slug='test',group='test',sessions=[dict(ended_ts=1700000000,summary="sample")],commits=[])])))
 with (d/'rows').open('w') as f:
  for i in range(n):
   sha=hashlib.sha256(str(i).encode()).hexdigest()[:40]
   print(json.dumps(dict(sha=sha,ts=1700000000-i,subject='merge commit release issue '+str(i%717),author='fixture')),file=f)
 start=time.monotonic()
 subprocess.run(['./dost-seal','pack',d/'in',d/'archive','--new-key',d/'key','--commit-lines','test='+str(d/'rows')],check=True,stdout=subprocess.DEVNULL)
 w.writerow([n,40,round(time.monotonic()-start,3),resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss,(d/'archive').stat().st_size])
