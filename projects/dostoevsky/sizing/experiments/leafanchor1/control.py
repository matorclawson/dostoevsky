import json,os,pathlib,select,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);out=root/'allowed';helper=root/'pidinfo'
def identity(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
def until(f,seconds=5):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  if f():return
  time.sleep(.01)
 raise RuntimeError('condition timeout')
def watcher(anchor):
 q=select.kqueue()
 try:
  q.control([select.kevent(anchor,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ENABLE,fflags=select.KQ_NOTE_EXIT)],0,0)
  (out/'watcher-ready').write_text('ready')
  q.control(None,1,8)
 finally:q.close()
def run():
 guard=subprocess.Popen([sys.executable,__file__,str(root),'watcher',str(os.getpid())],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 leaf=None
 try:
  until(lambda:(out/'watcher-ready').exists())
  leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time;pathlib.Path(sys.argv[1]).write_text('ready');time.sleep(10)",str(out/'leaf-ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
  until(lambda:(out/'leaf-ready').exists());before=identity(leaf.pid)
  time.sleep(.3);healthy=guard.poll() is None and leaf.poll() is None and identity(leaf.pid)==before
  guard.kill();guard.wait(timeout=5)
  # This process is the sole parent and reaper of the leaf; the PID remains
  # reserved after poll() returns live until this parent calls wait().
  pre=leaf.poll();sent=False
  if pre is None:
   try:os.kill(leaf.pid,signal.SIGKILL);sent=True
   except ProcessLookupError:pass
  rc=leaf.wait(timeout=5)
  result=dict(watcher_exit=guard.returncode,healthy=healthy,leaf_before=before,leaf_exit=rc,leaf_after=identity(leaf.pid),cleanup_sent=sent)
  assert healthy and guard.returncode==-9 and before and sent and rc==-9 and result['leaf_after'] is None,result
  return result
 finally:
  if guard.poll() is None:guard.kill();guard.wait(timeout=5)
  if leaf and leaf.poll() is None:leaf.kill();leaf.wait(timeout=5)
if len(sys.argv)>2:watcher(int(sys.argv[3]))
else:print(json.dumps(run(),sort_keys=True))
