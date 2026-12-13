import json,os,pathlib,select,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);helper=root/'pidinfo'
def identity(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip() if p.returncode==0 else None
def until(f,seconds=5):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  if f():return
  time.sleep(.01)
 raise RuntimeError('condition timeout')
def guardian(mode,pid,expected):
 out=root/'allowed'/mode;q=select.kqueue();result={}
 try:
  before=identity(pid)
  if before!=expected:result={'reason':'identity_mismatch','before':before,'expected':expected};return
  try:q.control([select.kevent(pid,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ENABLE,fflags=select.KQ_NOTE_EXIT)],0,0)
  except OSError as e:result={'reason':'registration_error','errno':e.errno};return
  (out/'registered').write_text('registered')
  until(lambda:(out/'proceed').exists())
  events=q.control(None,1,0);after=identity(pid)
  if events:result={'reason':'pending_exit','ident':int(events[0].ident),'flags':int(events[0].fflags),'after':after};return
  if after!=expected:result={'reason':'identity_changed','after':after};return
  # This marker stands in for launching work; never launch when checks fail.
  (out/'launched').write_text('would launch')
  result={'reason':'admitted','after':after}
 finally:
  q.close();(out/'result').write_text(json.dumps(result))
def supervisor(mode):
 out=root/'allowed'/mode;actual=identity(os.getpid())
 if not actual:raise RuntimeError('no supervisor identity')
 expected=actual if mode!='mismatch' else actual+'-wrong'
 g=subprocess.Popen([sys.executable,__file__,str(root),'guardian',mode,str(os.getpid()),expected],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 (out/'supervisor-ready').write_text('ready')
 if mode=='mismatch':g.wait(timeout=5)
 else:time.sleep(8)
def run(mode):
 out=root/'allowed'/mode;out.mkdir()
 p=subprocess.Popen([sys.executable,__file__,str(root),'supervisor',mode],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 try:
  until(lambda:(out/'supervisor-ready').exists())
  if mode=='race':
   until(lambda:(out/'registered').exists());os.kill(p.pid,signal.SIGKILL);p.wait(timeout=5);(out/'proceed').write_text('go')
  elif mode=='live':
   until(lambda:(out/'registered').exists());(out/'proceed').write_text('go')
  until(lambda:(out/'result').exists());r=json.loads((out/'result').read_text());r.update(launched=(out/'launched').exists(),supervisor=p.pid)
  if mode=='mismatch':assert r['reason']=='identity_mismatch' and not r['launched'],r
  elif mode=='race':assert r['reason']=='pending_exit' and r['ident']==p.pid and not r['launched'],r
  else:assert r['reason']=='admitted' and r['launched'],r
  return r
 finally:
  if p.poll() is None:p.kill();p.wait(timeout=5)
if len(sys.argv)>2:
 if sys.argv[2]=='guardian':guardian(sys.argv[3],int(sys.argv[4]),sys.argv[5])
 elif sys.argv[2]=='supervisor':supervisor(sys.argv[3])
else:print(json.dumps({m:run(m) for m in ('mismatch','race','live')},sort_keys=True))
