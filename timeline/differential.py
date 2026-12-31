from pathlib import Path as P
import random,json,sys,tempfile,subprocess,os,csv
sys.path.insert(0,str(P(__file__).resolve().parent))
from pack import pack
with tempfile.TemporaryDirectory() as d:
 d=P(d);key=d/'key';key.write_text(os.urandom(32).hex())
 r=random.Random(193);long='x'*20000
 cards=[dict(hex6='abc123',opened='2026-01-01T00:00Z',project='b',status='OPEN',summary='sharedmarker')]
 lanes=[dict(slug=k,group='g',open_card_ids=['abc123'],sessions=[],commits=[]) for k in ['a','b']]
 for i in range(10000):
  words=['common']+['s'+str(j) for j in range(10) if r.random()<(j+1)*.087]
  words+=['alpha']*(r.randrange(8) if i%3 else 0)
  if i==550:words+=[long,'𐐨','ＡＡＡ','한글','豈','ꜣ','𠀀','龥']+['wide']*66000
  lanes[i%2]['commits'].append(dict(ts=1700000000-i,sha=f'{i:09x}',subject=' '.join(words)))
 x=dict(lanes=lanes,open_cards=cards,source_texts={},now_ts=1780000000)
 src=d/'in';src.write_text(json.dumps(x,ensure_ascii=False))
 with open(sys.argv[1]+'/Differential.csv','w') as f:
  w=csv.writer(f);w.writerow(['writer','queries','unicode_and_long','shared_lanes','max_top_k','result'])
  for native in [True,False]:
   name='native' if native else 'python';dst=d/name
   if native:subprocess.run(['./dost-seal','pack',src,dst,'--key-file',key],check=True)
   else:pack(x,dst,bytes.fromhex(key.read_text()))
   subprocess.run(['node','differential.mjs',dst,key],check=True)
   w.writerow([name,120,8,2,100,'PASS'])
