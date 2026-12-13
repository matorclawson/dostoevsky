import errno,hashlib,json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); allowed=root/'allowed'; denied=root/'denied'; profile=root/'leaf.sb'; cli=root/'cli'; store=allowed/'store'
payload=allowed/'payload'; payload.write_bytes(b'test record')
digest=hashlib.sha256(payload.read_bytes()).hexdigest(); ident='sizing/fixture/doc-0/rev/'+digest
(allowed/'manifest').write_text(f'{ident}\t{digest}\t{payload}\t1\tsizing/doc-0\n')
fd=os.open(denied/'fd-target',os.O_CREAT|os.O_WRONLY|os.O_TRUNC,0o600);os.dup2(fd,9,inheritable=True)
if fd!=9:os.close(fd)
def run(args):
 p=subprocess.run(['/usr/bin/sandbox-exec','-f',str(profile),*map(str,args)],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,close_fds=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1'),timeout=20)
 return {'exit':p.returncode,'stdout':p.stdout,'stderr':p.stderr}
put=run([cli,'mem','put-many','--manifest',allowed/'manifest','--store',store])
get=run([cli,'mem','get',ident+'/1','--store',store])
ids=run([cli,'mem','ids','--prefix','sizing/fixture/','--store',store])
snapshot=run([cli,'mem','snapshot','--store',store])
reindex=run([cli,'mem','reindex','--store',store])
reopen=run([root/'reopen',store]);missing=run([root/'reopen',allowed/'missing'])
denied_put=run([cli,'mem','put-many','--manifest',allowed/'manifest','--store',denied/'store'])
probe="""import json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]);r={}
for name,fn in [('outside',lambda:(root/'denied'/'escape').write_text('x')),('fd',lambda:os.write(9,b'x')),('spawn',lambda:subprocess.run(['/usr/bin/true'],check=True))]:
 try:fn();r[name]='allowed'
 except OSError as e:r[name]=e.errno
print(json.dumps(r))
"""
control=run([sys.executable,'-c',probe,root]);os.close(9)
result={'put':put,'get':get,'ids':ids,'snapshot':snapshot,'reindex':reindex,'reopen':reopen,'missing':missing,'denied_put':denied_put,'denied_store_exists':(denied/'store').exists(),'probe':control,'denied_bytes':(denied/'fd-target').stat().st_size};print(json.dumps(result,sort_keys=True))
r=json.loads(control['stdout']) if control['exit']==0 else {}
if not (all(result[n]['exit']==0 for n in ('put','get','ids','snapshot','reindex','reopen')) and get['stdout']=='test record' and ident in ids['stdout'] and json.loads(reopen['stdout']).get('closed') is True and missing['exit']!=0 and denied_put['exit']!=0 and not result['denied_store_exists'] and r.get('outside') in (errno.EPERM,errno.EACCES) and r.get('fd')==errno.EBADF and r.get('spawn')==errno.EPERM and result['denied_bytes']==0):sys.exit(1)
