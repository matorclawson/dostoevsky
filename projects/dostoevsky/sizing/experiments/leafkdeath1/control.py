import json,os,pathlib,signal,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);out=root/'allowed';helper=root/'pidinfo'
def info(pid):
 p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
 return p.stdout.strip().split() if p.returncode==0 else None
def until(f,seconds=5):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  v=f()
  if v:return v
  time.sleep(.01)
 raise RuntimeError('condition timeout')
def guardian():
 leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready');time.sleep(8)",str(out/'ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 (out/'leaf').write_text(str(leaf.pid));time.sleep(10)
def run():
 p=subprocess.Popen([sys.executable,__file__,str(root),'guardian'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
 leaf=None;before=None;sent=False
 try:
  until(lambda:(out/'leaf').exists() and (out/'ready').exists());leaf=int((out/'leaf').read_text());before=info(leaf)
  if not before or int(before[3])!=p.pid:raise RuntimeError('child identity/parent mismatch')
  os.kill(p.pid,signal.SIGKILL);p.wait(timeout=5)
  after=until(lambda:(v if (v:=info(leaf)) and v[:3]==before[:3] and int(v[3])!=p.pid else None))
  return dict(guardian_exit=p.returncode,before=before,reparented=after,survived=True)
 finally:
  # The test leaf is bounded; this best-effort cleanup has a non-atomic PID check.
  if p.poll() is None:p.kill();p.wait(timeout=5)
  if leaf and before:
   current=info(leaf)
   if current and current[:3]==before[:3]:
    try:os.kill(leaf,signal.SIGKILL);sent=True
    except ProcessLookupError:pass
   for _ in range(100):
    if info(leaf) is None:break
    time.sleep(.02)
   (out/'cleanup.json').write_text(json.dumps(dict(sent=sent,after=info(leaf))))
if len(sys.argv)>2:guardian()
else:
 result=run();result['cleanup']=json.loads((out/'cleanup.json').read_text());print(json.dumps(result,sort_keys=True))
 if not result['cleanup']['sent'] or result['cleanup']['after'] is not None:sys.exit(1)
