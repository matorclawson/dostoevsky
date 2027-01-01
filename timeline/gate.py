"""Validate comparison completeness, report exact-match gates and optional latency gate."""
import csv,sys,statistics
from collections import defaultdict
def require(ok):
 if not ok:raise ValueError('incomplete or invalid comparison')
by=defaultdict(list)
for r in csv.DictReader(open(sys.argv[1])):
 require(r['parity']=='PASS' and 0<float(r['ms'])<float('inf'))
 require(r['fixture']==('mixed' if r['query']=='membership sparse ranked' else 'beyond'))
 by[r['query']].append(r)
require(set(by)=={'membership sparse ranked','zulu zebra','zulu alpha','alpha rare','zulu rare','zulu zebra alpha','zulu 00000012e','alpha 00000012e'})
w=csv.writer(sys.stdout)
w.writerow('query,reader,N,median_ms,max_ms,below30,median_reads,median_bytes,certified,union,seeded_trials,conditional'.split(','))
ok=True
for query,rows in by.items():
 require(''.join(x['reader'] for x in rows)=='E'+'ABBA'*4 and [int(x['trial']) for x in rows]==list(range(17)))
 for arm in 'AB':
  sel=[x for x in rows if x['reader']==arm]
  def col(k):return [int(x[k]) for x in sel]
  ms=[float(x['ms']) for x in sel]
  w.writerow([query,arm,len(ms),round(statistics.median(ms),3),round(max(ms),3),sum(t<30 for t in ms),statistics.median(col('reads')),statistics.median(col('bytes')),sum(col('certified')),sum(col('union')),sum(v>0 for v in col('seeded')),sum(col('conditional'))])
  if arm=='B':ok &= max(ms)<30
if '--enforce' in sys.argv and not ok:raise SystemExit(2)
