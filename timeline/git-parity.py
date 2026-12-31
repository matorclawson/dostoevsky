"""Compare encrypted stream exports with the frozen writer, including nonmonotonic Git clocks."""
import subprocess,os,sys,tempfile,json,hashlib,csv
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
from page_oracle import clear
base=Path(sys.argv[1]).resolve()
assert hashlib.sha256(base.read_bytes()).hexdigest()=='87d345bd21c2ddaf4a7c7806b8c73a6c8447b9b38723c022fbc43c7666744dd3'
w=csv.writer(sys.stdout);w.writerow(['case','compared_pages','status'])
with tempfile.TemporaryDirectory() as tmp:
 d=Path(tmp);repo=d/'repo';subprocess.run(['git','init','-q',repo],check=True)
 def git(*args,ts=1700000000):
  dt=f'{ts} +0000'
  return subprocess.check_output(['git','-C',repo,'-c','user.name=test','-c','user.email=test@example.invalid',*args],env=dict(os.environ,GIT_AUTHOR_DATE=dt,GIT_COMMITTER_DATE=dt)).decode().strip()
 for i,t in enumerate([1,-5,100,0,0,32,6,99,0]):git('commit','-q','--allow-empty','-m','hello commit £'+str(i),ts=1700000000+t)
 short=git('rev-parse','HEAD')[:9]
 meta=dict(lanes=[dict(slug='demo',group='G',commits=[dict(sha=short,ts=1700000000,subject='old'),dict(sha='unmatched',ts=1700000000,subject='legacy')],sessions=[dict(ended_ts=1700000000,summary='test')],open_card_ids=['abc123'])],open_cards=[dict(hex6='abc123',opened='2026-01-01T00:41Z',project='demo',status='OPEN',summary='review')],source_texts={'paper.md':'handover'},now_ts=1800000000)
 for name,argv in [('git-clock-ties',['--repo','demo='+str(repo)]),('commit-lines',[]),('wide',[])]:
  if name=='commit-lines':
   lane=meta['lanes'][0];lane['commits']=[dict(sha=hashlib.sha256(str(i).encode()).hexdigest()[:40],subject='release test '+str(i%50),ts=1700000000-i) for i in range(13000)]
  if name=='wide':lane['commits'][17]['subject']='wide '*66000
  def pack(wr,label,options):
   path=d/(name+label);key=path.with_suffix('.key')
   (d/'x').write_text(json.dumps(meta))
   subprocess.run([wr,'pack',d/'x',path,'--new-key',key,*options],stdout=subprocess.DEVNULL,check=True)
   return list(clear(path,key))
  a=pack(base,'-a',argv)
  if name=='commit-lines':
   (d/'rows').write_text(''.join(json.dumps(r)+'\n' for r in lane['commits']))
   records=lane['commits'];lane['commits']=[];argv=['--commit-lines','demo='+str(d/'rows')]
  b=pack('./dost-seal','-b',argv)
  assert a==b,name
  w.writerow([name,len(a),'PASS'])
  if name=='commit-lines':lane['commits']=records
