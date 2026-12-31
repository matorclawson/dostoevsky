"""Compare the three reader paths with independent corpus-specific scores."""
from pathlib import Path as P
import csv,sys,tempfile,os,json,subprocess,math,heapq
from playwright.sync_api import sync_playwright
n=int(sys.argv[1]) if len(sys.argv)>1 else 200000
def length(i):return 5+i%4+i%3+i%17
avg=sum(map(length,range(n)))/n
def impact(f,df,d):
 return math.log((n+1)/(df+0.5))*f*2.2/(f+0.3+0.9*d/avg)
def point(i):
 d=length(i)
 return impact(1,n,d)+impact(1+i%4,n,d)+impact(i%3,n-(n+2)//3,d)
gold=heapq.nsmallest(100,range(n),key=lambda i:(-point(i),i))
w=csv.writer(sys.stdout);w.writerow('n,k,mode,rank_ms,rank_reads,bytes,scored,probes,certified,oracle'.split(','))
with tempfile.TemporaryDirectory() as td,sync_playwright() as pw:
 d=P(td)
 with (d/'input').open('w') as f:
  f.write('{"lanes":[{"slug":"demo","group":"G","sessions":[],"commits":[')
  for i in range(n):
   if i:f.write(',')
   f.write(json.dumps(dict(sha=f'{i:09x}',ts=1700000000-i,subject='membership '+'sparse '*(1+i%4)+'ranked '*(i%3)+'rest '*(i%17))))
  f.write(']}],"now_ts":1700000000}')
 subprocess.run(['./dost-seal','pack',d/'input',d/'archive','--new-key',d/'key'],stdout=subprocess.DEVNULL,check=True)
 b=pw.chromium.launch(executable_path=os.getenv('CHROMIUM') or None)
 p=b.new_page();p.goto(P('fleet/candidate.html').resolve().as_uri());p.locator('#file').set_input_files(d/'archive')
 for k in [1,10,100]:
  for mode in ['full','point','lead']:
   stats,hits=p.evaluate("""async ([key,k,mode])=>{
    let a=new DostEncryptedArchive($('file').files[0]);await a.unlock(key)
    a.noLead=mode==='point';a.exhaustive=mode==='full'
    let start=performance.now(),h=await a.search('membership sparse ranked',k,false)
    let stats=[performance.now()-start,a.reads-2,a.bytes-16412,a.scored,a.probes,a.certified]
    await a.hydrate(h);a.close();return [stats,h.map(x=>[x.doc[3].sha,x.score])]
   }""",[(d/'key').read_text(),k,mode])
   assert [int(h[0],16) for h in hits]==gold[:k]
   assert all(abs(h[1]-point(i))<1e-12 for h,i in zip(hits,gold))
   w.writerow([n,k,mode,*stats,'PASS']);sys.stdout.flush()
 b.close()
