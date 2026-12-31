"""Offline export from an operator-reviewed map of local repositories."""
import argparse,subprocess,secrets,json,os,hashlib,csv,sys
from pathlib import Path as P
sys.path.insert(0,str(P(__file__).resolve().parent))
from pack import load,pack,readkey
a=argparse.ArgumentParser()
a.add_argument('timeline');a.add_argument('repos',type=P);a.add_argument('out',type=P)
a.add_argument('--asset-dir');a.add_argument('--proof',action='append',default=[]);a.add_argument('--extra',action='append',default=[])
a.add_argument('--min-commits',type=int,default=181559);a.add_argument('--min-repos',type=int,default=48)
a.add_argument('--key-file',type=P);a.add_argument('--preflight',action='store_true')
o=a.parse_args()
os.umask(0o077);os.environ.update(GIT_NO_LAZY_FETCH='1',GIT_TERMINAL_PROMPT='0',GIT_NO_REPLACE_OBJECTS='1')
def unique(items):
 d=dict(items)
 if len(d)!=len(items):raise ValueError('duplicate slug')
 return d
repos=json.loads(o.repos.read_text(),object_pairs_hook=unique)
if not isinstance(repos,dict) or len(repos)<max(1,o.min_repos):raise SystemExit('Review repository inventory')
specs=[];rows=[];dirs=set();failed=[]
def git(*args):return subprocess.check_output(['git','-C',folder,*args],text=True).strip()
def refhash():return hashlib.sha256((git('show-ref','--head')).encode()).hexdigest()
for slug,path in sorted(repos.items()):
 folder=P(path).expanduser().resolve(strict=True)
 bare=git('rev-parse','--is-bare-repository')=='true'
 gitdir=P(git('rev-parse','--absolute-git-dir')).resolve()
 if bare:
  if gitdir not in (folder,folder/'.git'):raise ValueError('unexpected bare directory '+slug)
  print('Review explicit bare checkout',slug,file=sys.stderr)
 elif P(git('rev-parse','--show-toplevel')).resolve()!=folder:raise ValueError(slug)
 if '=' in slug or not slug or gitdir in dirs:raise ValueError(slug)
 dirs.add(gitdir)
 if git('rev-parse','--is-shallow-repository')!='false':failed.append(slug);continue
 refs=refhash();count=int(git('rev-list','--count','--all'))
 if not count:raise ValueError(slug)
 specs.append(slug+'='+str(folder));rows.append((slug,count,refs))
if failed:raise SystemExit('Shallow clones detected. Fetch complete history and retry. '+', '.join(failed))
total=sum(r[1] for r in rows)
if total<o.min_commits:raise SystemExit('Too few local revisions')
print('Local lanes',len(rows),'reachable commits summed per repository',total)
if o.min_repos==48:
 expected=set(json.loads(P(__file__).with_name('repos.example.json').read_text()))
 if set(repos)!=expected:raise SystemExit('roster drift from c000, review explicit roster before export')
if o.preflight:sys.exit(0)
x=load(o.timeline,specs,o.extra,o.proof,o.asset_dir)
for (slug,count,refs),spec in zip(rows,specs):
 folder=spec.split('=',1)[1]
 if refhash()!=refs:raise ValueError('ref drift '+slug)
for lane in x['lanes']:
 if lane['commits'] and lane['slug'] not in repos:raise ValueError('unmapped '+lane['slug'])
o.out.mkdir()
with (o.out/'inventory.csv').open('x') as f:
 w=csv.writer(f);w.writerow(['lane','reachable','refs_sha256']);w.writerows(rows)
with (o.out/'coverage.csv').open('x') as f:
 w=csv.writer(f);w.writerow(['lane','reachable','included','extra_from_inventory'])
 local={k:n for k,n,_ in rows}
 for l in x['lanes']:
  k=l['slug'];n=local.get(k,0);w.writerow([k,n,len(l['commits']),len(l['commits'])-n])
if o.key_file:key=readkey(o.key_file)
else:
 key=secrets.token_bytes(32)
 with (o.out/'PRIVATE.key').open('x') as f:f.write(key.hex()+'\n')
dest=o.out/'dashboard';dest.mkdir()
archive=dest/'zeo-history.dost'
stats=pack(x,archive,key)
(dest/'ZEO-Progress-Timeline-LIVE.html').write_bytes(P(__file__).with_name('ZEO-Progress-Timeline-LIVE.html').read_bytes())
with archive.open('rb') as f:stats['sha256']=hashlib.file_digest(f,'sha256').hexdigest()
(o.out/'receipt.json').write_text(json.dumps(stats))
print(stats)
