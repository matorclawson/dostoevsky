import json,os,pathlib,select,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);helper=root/'pidinfo';out=root/'allowed'
def identity(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
def until(f,seconds=5):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  if f():return
  time.sleep(.01)
 raise RuntimeError('condition timeout')
def guardian(pid,expected):
 q=select.kqueue();leaf=None
 try:
  if identity(pid)!=expected:raise RuntimeError('identity mismatch before registration')
  q.control([select.kevent(pid,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ENABLE,fflags=select.KQ_NOTE_EXIT)],0,0)
  if q.control(None,1,0) or identity(pid)!=expected:raise RuntimeError('supervisor already exited')
  (out/'checked').write_text('checked')
  until(lambda:(out/'proceed').exists())
  leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(10)",str(out/'leaf-ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
  until(lambda:(out/'leaf-ready').exists())
  before=identity(leaf.pid);events=q.control(None,1,3)
  if not events:raise RuntimeError('missing supervisor exit event')
  if leaf.poll() is None:os.kill(leaf.pid,signal.SIGKILL)
  rc=leaf.wait(timeout=5)
  result=dict(event_pid=int(events[0].ident),event_flags=int(events[0].fflags),leaf_pid=leaf.pid,leaf_identity=before,leaf_exit=rc,leaf_after=identity(leaf.pid))
  (out/'result').write_text(json.dumps(result))
 finally:
  if leaf and leaf.poll() is None:leaf.kill();leaf.wait(timeout=5)
  q.close()
def supervisor():
 expected=identity(os.getpid())
 if not expected:raise RuntimeError('no supervisor identity')
 g=subprocess.Popen([sys.executable,__file__,str(root),'guardian',str(os.getpid()),expected],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 until(lambda:(out/'checked').exists());time.sleep(8);g.wait(timeout=5)
def run():
 p=subprocess.Popen([sys.executable,__file__,str(root),'supervisor'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 try:
  until(lambda:(out/'checked').exists());os.kill(p.pid,signal.SIGKILL);p.wait(timeout=5)
  (out/'proceed').write_text('go');until(lambda:(out/'result').exists())
  r=json.loads((out/'result').read_text());r['supervisor']=p.pid
  assert r['event_pid']==p.pid and r['event_flags'] & select.KQ_NOTE_EXIT and r['leaf_identity'] and r['leaf_exit']==-9 and r['leaf_after'] is None,r
  return r
 finally:
  if p.poll() is None:p.kill();p.wait(timeout=5)
if len(sys.argv)>2:
 if sys.argv[2]=='guardian':guardian(int(sys.argv[3]),sys.argv[4])
 elif sys.argv[2]=='supervisor':supervisor()
else:print(json.dumps(run(),sort_keys=True))
