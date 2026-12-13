import errno,json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); allowed=root/'allowed'; denied=root/'denied'; profile=root/'leaf.sb'
rows=[{'row':0,'kind':'present','elapsed_ns':10,'ok':True},{'row':0,'kind':'absent','elapsed_ns':20,'ok':True},{'row':1,'kind':'present','elapsed_ns':30,'ok':True},{'row':1,'kind':'absent','elapsed_ns':40,'ok':True}]
(allowed/'samples').write_text('1 preflight available=100 stop_at=50\n'+''.join(json.dumps(r)+'\n' for r in rows)+'2 finished available=100 stop_at=50\n')
(allowed/'duplicate').write_text(''.join(json.dumps(r)+'\n' for r in rows+[rows[0]]))
fd=os.open(denied/'fd-target',os.O_CREAT|os.O_WRONLY|os.O_TRUNC,0o600);os.dup2(fd,9,inheritable=True)
if fd!=9:os.close(fd)
def run(args):
 p=subprocess.run(['/usr/bin/sandbox-exec','-f',str(profile),sys.executable,*map(str,args)],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,close_fds=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1'),timeout=10)
 return {'exit':p.returncode,'stdout':p.stdout,'stderr':p.stderr}
good=run([root/'summarize-sample.py',allowed/'samples','--records','2'])
bad=run([root/'summarize-sample.py',allowed/'duplicate','--records','2'])
probe="""import json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]);r={}
for name,fn in [('outside',lambda:(root/'denied'/'escape').write_text('x')),('fd',lambda:os.write(9,b'x')),('spawn',lambda:subprocess.run(['/usr/bin/true'],check=True))]:
 try:fn();r[name]='allowed'
 except OSError as e:r[name]=e.errno
print(json.dumps(r))
"""
control=run(['-c',probe,root]);os.close(9)
result={'good':good,'duplicate':bad,'probe':control,'denied_bytes':(denied/'fd-target').stat().st_size};print(json.dumps(result,sort_keys=True))
r=json.loads(control['stdout']) if control['exit']==0 else {};out=json.loads(good['stdout']) if good['exit']==0 else {}
k=out.get('kinds',{})
if not (good['exit']==0 and k.get('present')=={'count':2,'p50':10,'p90':30,'p99':30} and k.get('absent')=={'count':2,'p50':20,'p90':40,'p99':40} and bad['exit']!=0 and r.get('outside') in (errno.EPERM,errno.EACCES) and r.get('fd')==errno.EBADF and r.get('spawn')==errno.EPERM and result['denied_bytes']==0):sys.exit(1)
