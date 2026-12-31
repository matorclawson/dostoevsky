"""Same encrypted bytes across readers. Independent exhaustive control, fresh tabs, post-unlock."""
import csv,json,os,tempfile,subprocess,sys
from pathlib import Path as P
from playwright.sync_api import sync_playwright
w=csv.writer(sys.stdout);w.writerow('fixture,query,trial,reader,ms,reads,bytes,scored,certified,union,seeded,extra_pages,merged,conditional,filtered,virtual,probeRuns,parity'.split(','))
with tempfile.TemporaryDirectory() as td,sync_playwright() as pw:
 d=P(td);browser=pw.chromium.launch(executable_path=os.getenv('CHROMIUM') or None)
 for shape,queries in [('mixed',['membership sparse ranked']),('beyond',['zulu zebra','zulu alpha','zulu rare','alpha rare','zulu zebra alpha','zulu 00000012e','alpha 00000012e'])]:
  with (d/'input').open('w') as f:
   f.write('{"lanes":[{"slug":"demo","group":"G","sessions":[],"commits":[')
   for i in range(200000):
    s='membership '+'sparse '*(1+i%4)+'ranked '*(i%3)+'rest '*(i%17)
    if shape=='beyond':
     s='alpha beta gamma theta omega delta '+('zulu zebra '*10 if 110000<=i<110040 else 'zulu zebra ')+('rare' if i%101==0 else '')
    if i:f.write(',')
    f.write(json.dumps(dict(sha=f'{i:09x}',ts=1700000000-i,subject=s)))
   f.write(']}],"now_ts":1700000000}')
  key=d/(shape+'.key')
  subprocess.run(['./dost-seal','pack',d/'input',d/shape,'--new-key',key],stdout=subprocess.DEVNULL,check=True)
  for q in queries:
   for j,arm in enumerate('E'+'ABBA'*4):
    p=browser.new_page();p.goto(P('fleet/592b.html' if arm=='A' else 'ZEO-Progress-Timeline-LIVE.html').resolve().as_uri())
    p.locator('#file').set_input_files(d/shape)
    stats,hits=p.evaluate("""async ([key,q,arm])=>{
     const a=new DostEncryptedArchive($('file').files[0]);await a.unlock(key);a.exhaustive=arm==='E'
     let bytes=a.bytes,t=performance.now(),h=await a.search(q)
     return [[performance.now()-t,a.reads-2,a.bytes-bytes,a.scored,a.certified,a.ta||0,a.seeded||0,a.crossReads||0,a.merged||0,a.conditional||0,a.filtered||0,a.virtual||0,a.probeRuns||0],h.map(x=>[x.id,x.score,x.doc])]
    }""",[key.read_text(),q,arm])
    if arm=='E':gold=hits
    assert len(hits)==10 and gold==hits,(q,j,arm)
    if arm=='B' and q=='zulu zebra':assert stats[5]==1
    w.writerow([shape,q,j,arm,*stats,'PASS']);sys.stdout.flush();p.close()
 browser.close()
