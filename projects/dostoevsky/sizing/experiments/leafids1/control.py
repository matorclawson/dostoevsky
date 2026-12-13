import errno,json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); allowed=root/'allowed'; denied=root/'denied'; profile=root/'leaf.sb'
digest='a'*64
rows=[{'id':'fixture/a','order':1,'sha256':digest},{'id':'fixture/b','order':1,'sha256':digest}]
(allowed/'source').write_text('guard started\n'+json.dumps(rows)+'\nguard finished\n')
(allowed/'bad-source').write_text('guard only\n')
(allowed/'manifest').write_text(''.join(f"{r['id']}\t{digest}\t{allowed}/payload\t1\tfixture\n" for r in rows))
fd=os.open(denied/'fd-target',os.O_CREAT|os.O_WRONLY|os.O_TRUNC,0o600);os.dup2(fd,9,inheritable=True)
if fd!=9: os.close(fd)
def run(args):
 p=subprocess.run(['/usr/bin/sandbox-exec','-f',str(profile),sys.executable,*map(str,args)],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,close_fds=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1'),timeout=10)
 return {'exit':p.returncode,'stdout':p.stdout,'stderr':p.stderr}
extract=run([root/'extract-ids.py',allowed/'source',allowed/'ids'])
verify=run([root/'verify-ids.py','--manifest',allowed/'manifest','--ids',allowed/'ids','--records','2'])
bad_extract=run([root/'extract-ids.py',allowed/'bad-source',allowed/'bad-ids'])
rows[0]['sha256']='b'*64;(allowed/'mismatch').write_text(json.dumps(rows))
bad_verify=run([root/'verify-ids.py','--manifest',allowed/'manifest','--ids',allowed/'mismatch','--records','2'])
probe="""import json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]);r={}
for name,fn in [('outside',lambda:(root/'denied'/'escape').write_text('x')),('fd',lambda:os.write(9,b'x')),('spawn',lambda:subprocess.run(['/usr/bin/true'],check=True))]:
 try: fn();r[name]='allowed'
 except OSError as e:r[name]=e.errno
print(json.dumps(r))
"""
control=run(['-c',probe,root]);os.close(9)
result={'extract':extract,'verify':verify,'bad_extract':bad_extract,'bad_verify':bad_verify,'bad_output_exists':(allowed/'bad-ids').exists(),'ids':json.loads((allowed/'ids').read_text()) if (allowed/'ids').exists() else None,'probe':control,'denied_bytes':(denied/'fd-target').stat().st_size}
print(json.dumps(result,sort_keys=True))
r=json.loads(control['stdout']) if control['exit']==0 else {}
if not (extract['exit']==0 and verify['exit']==0 and json.loads(verify['stdout']).get('matched') and len(result['ids'])==2 and bad_extract['exit']!=0 and not result['bad_output_exists'] and bad_verify['exit']!=0 and r.get('outside') in (errno.EPERM,errno.EACCES) and r.get('fd')==errno.EBADF and r.get('spawn')==errno.EPERM and result['denied_bytes']==0):sys.exit(1)
