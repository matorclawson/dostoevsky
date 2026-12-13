import json,os,pathlib,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]); helper=root/'pidinfo'; rec=root/'allowed'/'record'
def identity(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
supervisor="""import pathlib,subprocess,sys,time
r=pathlib.Path(sys.argv[1]); p=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(r/'leaf.sb'),'/usr/bin/python3','-c',"import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(8)",str(r/'allowed'/'ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True,start_new_session=True)
(r/'allowed'/'record').write_text(str(p.pid))
time.sleep(15)
"""
p=subprocess.Popen([sys.executable,'-c',supervisor,str(root)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True,start_new_session=True)
pid=None;original=None;result={}
try:
 for _ in range(100):
  if rec.exists() and (root/'allowed'/'ready').exists():break
  if p.poll() is not None:raise RuntimeError('supervisor ended early')
  time.sleep(.02)
 pid=int(rec.read_text());original=identity(pid)
 if not original:raise RuntimeError('leaf identity unavailable')
 os.kill(p.pid,signal.SIGKILL);p.wait(timeout=5)
 current=identity(pid);result.update(supervisor_exit=p.returncode,leaf_pid=pid,identity=original,identity_after=current,leaf_survived=(current==original))
finally:
 if p.poll() is None:p.kill();p.wait(timeout=5)
 if pid and original and identity(pid)==original:
  os.kill(pid,signal.SIGKILL);result['test_cleanup_sent']=True
 for _ in range(50):
  if not pid or identity(pid) is None:break
  time.sleep(.1)
 result['identity_after_cleanup']=identity(pid) if pid else None
print(json.dumps(result,sort_keys=True))
if not (result.get('supervisor_exit')==-9 and result.get('leaf_survived') and result.get('test_cleanup_sent') and result.get('identity_after_cleanup') is None):sys.exit(1)
