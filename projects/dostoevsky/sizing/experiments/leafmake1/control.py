import errno,json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); allowed=root/'allowed'; denied=root/'denied'; profile=root/'leaf.sb'
(allowed/'sizes').write_text('0\n4\n4\n')
(allowed/'bad-sizes').write_text('1000001\n')
fd=os.open(denied/'fd-target',os.O_CREAT|os.O_WRONLY|os.O_TRUNC,0o600)
os.dup2(fd,9,inheritable=True)
if fd != 9: os.close(fd)
env=dict(os.environ,ZEO_ROOT='/Users/Shared/zeo',PYTHONDONTWRITEBYTECODE='1')
def run(args):
 p=subprocess.run(['/usr/bin/sandbox-exec','-f',str(profile),sys.executable,*map(str,args)],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,close_fds=True,env=env,timeout=10)
 return {'exit':p.returncode,'stdout':p.stdout,'stderr':p.stderr}
good=run([root/'make-inputs.py','--sizes',allowed/'sizes','--records','3','--output',allowed/'output'])
bad=run([root/'make-inputs.py','--sizes',allowed/'bad-sizes','--records','1','--output',allowed/'bad-output'])
probe="""import errno,json,os,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1]); r={}
try: (root/'denied'/'escape').write_text('x'); r['outside']='wrote'
except OSError as e: r['outside']=e.errno
try: os.write(9,b'x'); r['fd']='wrote'
except OSError as e: r['fd']=e.errno
try: subprocess.run(['/usr/bin/true'],check=True); r['spawn']='launched'
except OSError as e: r['spawn']=e.errno
print(json.dumps(r))
"""
control=run(['-c',probe,root]); os.close(9)
result={'good':good,'bad':bad,'probe':control,'manifest_lines':len((allowed/'output'/'manifest.tsv').read_text().splitlines()) if (allowed/'output'/'manifest.tsv').exists() else -1,'payload_size':(allowed/'output'/'payloads'/'4').stat().st_size if (allowed/'output'/'payloads'/'4').exists() else -1,'bad_output_exists':(allowed/'bad-output').exists(),'denied_bytes':(denied/'fd-target').stat().st_size}
print(json.dumps(result,sort_keys=True))
r=json.loads(control['stdout']) if control['exit']==0 else {}
if not (good['exit']==0 and result['manifest_lines']==3 and result['payload_size']==4 and bad['exit']!=0 and not result['bad_output_exists'] and control['exit']==0 and r.get('outside') in (errno.EPERM,errno.EACCES) and r.get('fd')==errno.EBADF and r.get('spawn')==errno.EPERM and result['denied_bytes']==0): sys.exit(1)
