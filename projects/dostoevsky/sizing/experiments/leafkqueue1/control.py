import json,os,pathlib,select,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]); helper=root/'pidinfo'
def identity(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
def until(f,seconds=6):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  if f():return
  time.sleep(.02)
 raise RuntimeError('test condition timed out')
def guardian(mode,pid):
 out=root/'allowed'/mode; q=select.kqueue()
 try:
  change=select.kevent(pid,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ENABLE,fflags=select.KQ_NOTE_EXIT)
  try:q.control([change],0,0)
  except OSError as e:
   (out/'result').write_text(json.dumps(dict(reason='registration_error',errno=e.errno)));return
  (out/'registered').write_text('registered')
  leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(10)",str(out/'ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
  (out/'leaf').write_text(str(leaf.pid))
  try:
   events=q.control(None,1,6)
   if leaf.poll() is None:
    try:os.kill(leaf.pid,signal.SIGKILL)
    except ProcessLookupError:pass
   rc=leaf.wait(timeout=5)
   (out/'result').write_text(json.dumps(dict(reason='exit_event' if events and events[0].fflags & select.KQ_NOTE_EXIT else 'timeout',ident=int(events[0].ident) if events else None,flags=int(events[0].fflags) if events else None,leaf_exit=rc)))
  finally:
   if leaf.poll() is None:leaf.kill();leaf.wait(timeout=5)
 finally:q.close()
def supervisor(mode):
 out=root/'allowed'/mode
 g=subprocess.Popen([sys.executable,__file__,str(root),'guardian',mode,str(os.getpid())],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 until(lambda:(out/'registered').exists() and (out/'ready').exists())
 (out/'supervisor-ready').write_text('ready')
 time.sleep(8)
 g.wait(timeout=5)
def live_test():
 out=root/'allowed'/'live';out.mkdir()
 p=subprocess.Popen([sys.executable,__file__,str(root),'supervisor','live'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 try:
  until(lambda:(out/'supervisor-ready').exists());pid=int((out/'leaf').read_text());before=identity(pid)
  if not before:raise RuntimeError('leaf absent')
  time.sleep(.6);quiet=identity(pid)==before and not (out/'result').exists()
  os.kill(p.pid,signal.SIGSTOP);time.sleep(.6)
  stopped=identity(pid)==before and not (out/'result').exists()
  os.kill(p.pid,signal.SIGCONT);os.kill(p.pid,signal.SIGKILL);p.wait(timeout=5)
  until(lambda:(out/'result').exists());r=json.loads((out/'result').read_text());r.update(supervisor=p.pid,quiet_alive=quiet,stopped_alive=stopped,leaf_before=before,leaf_after=identity(pid))
  assert quiet and stopped and r['reason']=='exit_event' and r['ident']==p.pid and r['leaf_exit']==-9 and r['leaf_after'] is None,r
  return r
 finally:
  if p.poll() is None:os.kill(p.pid,signal.SIGCONT);p.kill();p.wait(timeout=5)
def early_test():
 out=root/'allowed'/'early';out.mkdir();p=subprocess.Popen(['/usr/bin/true']);p.wait();pid=p.pid
 g=subprocess.run([sys.executable,__file__,str(root),'guardian','early',str(pid)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.PIPE,text=True,timeout=8)
 r=json.loads((out/'result').read_text());r.update(exited_pid=pid,leaf_created=(out/'leaf').exists(),guardian_exit=g.returncode)
 assert r['reason']=='registration_error' and not r['leaf_created'] and g.returncode==0,r
 return r
if len(sys.argv)>2:
 if sys.argv[2]=='guardian':guardian(sys.argv[3],int(sys.argv[4]))
 elif sys.argv[2]=='supervisor':supervisor(sys.argv[3])
else:print(json.dumps(dict(live=live_test(),early=early_test()),sort_keys=True))
