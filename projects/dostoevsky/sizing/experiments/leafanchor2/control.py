import json,os,pathlib,select,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);out=root/'allowed';helper=root/'pidinfo'
def ident(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
def until(f,seconds=5):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  if f():return
  time.sleep(.01)
 raise RuntimeError('condition timeout')
def watcher(parent):
 q=select.kqueue()
 try:
  q.control([select.kevent(parent,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ENABLE,fflags=select.KQ_NOTE_EXIT)],0,0)
  (out/'watcher-ready').write_text('ready');q.control(None,1,8)
 finally:q.close()
def anchor():
 w=subprocess.Popen([sys.executable,__file__,str(root),'watcher',str(os.getpid())],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 leaf=None
 try:
  until(lambda:(out/'watcher-ready').exists())
  leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time;pathlib.Path(sys.argv[1]).write_text('ready');time.sleep(10)",str(out/'leaf-ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
  until(lambda:(out/'leaf-ready').exists())
  (out/'ready.json').write_text(json.dumps(dict(watcher=w.pid,leaf=leaf.pid,leaf_identity=ident(leaf.pid))))
  # No signal or command from the observer enters this process. Wait for the
  # watcher's unexpected exit as a direct child, then kill our own leaf.
  watcher_exit=w.wait(timeout=5)
  was_alive=leaf.poll() is None;sent=False
  if was_alive:
   try:os.kill(leaf.pid,signal.SIGKILL);sent=True
   except ProcessLookupError:pass
  rc=leaf.wait(timeout=5)
  (out/'result.json').write_text(json.dumps(dict(watcher_exit=watcher_exit,leaf_was_alive=was_alive,cleanup_sent=sent,leaf_exit=rc,leaf_after=ident(leaf.pid))))
 finally:
  if w.poll() is None:w.kill();w.wait(timeout=5)
  if leaf and leaf.poll() is None:leaf.kill();leaf.wait(timeout=5)
def run():
 a=subprocess.Popen([sys.executable,__file__,str(root),'anchor'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 try:
  until(lambda:(out/'ready.json').exists());record=json.loads((out/'ready.json').read_text());wid=record['watcher'];before=ident(wid)
  if not before or not record['leaf_identity']:raise RuntimeError('missing identity')
  # Watcher is the live anchor's direct child, and anchor waits without reaping
  # it before this test signal. The observer is an independent process.
  os.kill(wid,signal.SIGKILL);until(lambda:(out/'result.json').exists());a.wait(timeout=5)
  r=json.loads((out/'result.json').read_text());r.update(observer_watcher_identity=before,anchor_exit=a.returncode)
  assert r['watcher_exit']==-9 and r['leaf_was_alive'] and r['cleanup_sent'] and r['leaf_exit']==-9 and r['leaf_after'] is None and a.returncode==0,r
  return r
 finally:
  if a.poll() is None:a.kill();a.wait(timeout=5)
if len(sys.argv)>2:
 if sys.argv[2]=='watcher':watcher(int(sys.argv[3]))
 elif sys.argv[2]=='anchor':anchor()
else:print(json.dumps(run(),sort_keys=True))
