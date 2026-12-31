import csv,os,sys,json,tempfile,subprocess,time,resource
from pathlib import Path as P
from playwright.sync_api import sync_playwright
out=P(sys.argv[1])
with open(out/'Cold.csv','w') as f:
 w=csv.writer(f);w.writerow('shape,N,pass,query,ms,reads,bytes,intervals_skipped,postings_scored,archive_bytes,pack_seconds,children_maxrss_kib,certified,probes,rejected'.split(','))
 for n,mixed in [(200000,False),(200000,True),(1000000,False),(1000000,True)]:
  with tempfile.TemporaryDirectory() as d:
   d=P(d);data=d/'x';archive=d/'test.dost'
   with data.open('w') as fp:
    fp.write('{"lanes":[{"slug":"demo","group":"G","sessions":[],"commits":[')
    for i in range(n):
     subject='membership sparse ranked'
     if mixed:subject='membership '+'sparse '*(1+i%4)+'ranked '*(i%3)+'rest '*(i%17)
     if i:fp.write(',')
     fp.write(json.dumps(dict(sha=f'{i:09x}',ts=1700000000-i,subject=subject)))
    fp.write(']}],"now_ts":1700000000}')
   start=time.monotonic();subprocess.run(['./dost-seal','pack',data,archive,'--new-key',d/'key'],check=True)
   took=time.monotonic()-start;rss=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
   with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.getenv('CHROMIUM') or None);page=browser.new_page()
    page.goto(P('ZEO-Progress-Timeline-LIVE.html').resolve().as_uri());page.locator('#file').set_input_files(archive)
    for j in range(7):
     for q in ['commit','membership sparse ranked','0000001aa']:
      row=page.evaluate("""async ([key,q])=>{
       let a=new DostEncryptedArchive($('file').files[0]);await a.unlock(key)
       let b=a.bytes,t=performance.now(),r=await a.search(q);let elapsed=performance.now()-t;
       check(r.length===(q==='0000001aa'?1:10))
       let row=[elapsed,a.reads-2,a.bytes-b,a.skips,a.scored,a.certified,a.probes,a.rejected];a.close();return row
      }""",[(d/'key').read_text(),q])
      w.writerow(['mixed' if mixed else 'uniform',n,j,q,*row[:5],archive.stat().st_size,round(took,3),rss,*row[5:]]);f.flush()
    browser.close()
