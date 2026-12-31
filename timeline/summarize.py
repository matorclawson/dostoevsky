import csv,statistics,sys
from pathlib import Path as P
out=P(sys.argv[1])
rows=list(csv.DictReader((out/'Cold.csv').open()))
with (out/'ColdSummary.csv').open('w') as f:
 w=csv.writer(f);w.writerow(['N','shape','query','samples','median_ms','max_ms','reads','bytes','skipped','scored','size','pack_s'])
 for t in dict.fromkeys((r['N'],r['shape'],r['query']) for r in rows):
  rs=[r for r in rows if (r['N'],r['shape'],r['query'])==t];ts=[float(r['ms']) for r in rs]
  assert len(rs)==7
  w.writerow([*t,len(rs),round(statistics.median(ts),3),round(max(ts),3),*list(rs[0].values())[5:11]])
