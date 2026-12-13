import json, os, pathlib, select, signal, subprocess, sys, time
root=pathlib.Path(sys.argv[1]); helper=root/'pidinfo'; timeout=1.2
def identity(pid):
    p=subprocess.run([str(helper),str(pid)],capture_output=True,text=True,timeout=3)
    return p.stdout.strip() if p.returncode==0 else None
def until(fn, seconds=7):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        if fn(): return
        time.sleep(.02)
    raise RuntimeError('timeout awaiting test condition')
def guardian(mode,fd):
    out=root/'allowed'/mode
    leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',"import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(15)",str(out/'ready')],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
    (out/'leaf').write_text(str(leaf.pid)); beats=0; deadline=time.monotonic()+timeout
    while True:
        wait=max(0,deadline-time.monotonic()); ready,_,_=select.select([fd],[],[],wait)
        if not ready: reason='timeout';break
        data=os.read(fd,128)
        if not data: reason='eof';break
        if b'X' in data: reason='command';break
        if any(x != ord('H') for x in data): reason='invalid';break
        beats+=len(data); deadline=time.monotonic()+timeout
    if leaf.poll() is None:
        try: os.kill(leaf.pid,signal.SIGKILL)
        except ProcessLookupError: pass
    rc=leaf.wait(timeout=5)
    (out/'result').write_text(json.dumps(dict(reason=reason,beats=beats,exit=rc)))
    os.close(fd)
def supervisor(mode):
    out=root/'allowed'/mode; rd,wr=os.pipe()
    g=subprocess.Popen([sys.executable,__file__,str(root),'guardian',mode,str(rd)],pass_fds=(rd,),close_fds=True,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    os.close(rd)
    if mode in ('death_leak','inject'):
        code="import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(4); pathlib.Path(sys.argv[2]).write_text('ended')"
        if mode=='inject':
            code="import os,pathlib,sys,time; fd=int(sys.argv[3]); pathlib.Path(sys.argv[1]).write_text('ready'); end=time.monotonic()+3.5; exec(\"while time.monotonic()<end:\\n os.write(fd,b'H'); time.sleep(.15)\"); pathlib.Path(sys.argv[2]).write_text('ended')"
        leak=subprocess.Popen([sys.executable,'-c',code,str(out/'holder-ready'),str(out/'holder-ended'),str(wr)],pass_fds=(wr,),close_fds=True,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        until(lambda:(out/'holder-ready').exists())
    until(lambda:(out/'ready').exists()); (out/'supervisor-ready').write_text('ready')
    started=time.monotonic()
    if mode=='delay':
        os.write(wr,b'H');time.sleep(2)
    while time.monotonic()-started<3:
        try: os.write(wr,b'H')
        except BrokenPipeError: break
        time.sleep(.15)
    if mode=='healthy': os.write(wr,b'X')
    os.close(wr);g.wait(timeout=4)
def run(mode):
    out=root/'allowed'/mode;out.mkdir()
    p=subprocess.Popen([sys.executable,__file__,str(root),'supervisor',mode],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,close_fds=True)
    try:
        until(lambda:(out/'supervisor-ready').exists());pid=int((out/'leaf').read_text());before=identity(pid)
        if not before: raise RuntimeError('leaf not alive')
        started=time.monotonic()
        healthy_live_after_deadline=None
        if mode=='healthy':
            time.sleep(2.5)
            healthy_live_after_deadline=p.poll() is None and identity(pid)==before and not (out/'result').exists()
        if mode in ('death_leak','inject'): os.kill(p.pid,signal.SIGKILL)
        injection_live=None
        if mode=='inject':
            time.sleep(2.5)
            injection_live=identity(pid)==before and not (out/'result').exists()
        if mode=='stopped': os.kill(p.pid,signal.SIGSTOP)
        until(lambda:(out/'result').exists());elapsed=time.monotonic()-started
        result=json.loads((out/'result').read_text());result.update(elapsed=elapsed,identity_before=before,identity_after=identity(pid),supervisor_alive=p.poll() is None,healthy_live_after_deadline=healthy_live_after_deadline,injection_live=injection_live,holder_open=not (out/'holder-ended').exists() if mode=='death_leak' else None)
        if mode=='stopped': os.kill(p.pid,signal.SIGCONT)
        p.wait(timeout=6)
        if mode in ('death_leak','inject'): until(lambda:(out/'holder-ended').exists(),seconds=6)
        expected='command' if mode=='healthy' else ('eof' if mode=='inject' else 'timeout')
        assert result['reason']==expected and result['exit']==-9 and result['identity_after'] is None, result
        if mode=='healthy': assert result['elapsed']>timeout*2 and result['beats']>=10 and healthy_live_after_deadline,result
        if mode=='stopped': assert result['supervisor_alive'],result
        if mode=='death_leak': assert result['holder_open'],result
        if mode=='delay': assert result['supervisor_alive'],result
        if mode=='inject': assert injection_live and result['elapsed']>timeout*2,result
        return result
    finally:
        if p.poll() is None:
            if mode=='stopped': os.kill(p.pid,signal.SIGCONT)
            p.kill();p.wait(timeout=5)
if len(sys.argv)>2:
    if sys.argv[2]=='guardian':guardian(sys.argv[3],int(sys.argv[4]))
    elif sys.argv[2]=='supervisor':supervisor(sys.argv[3])
else: print(json.dumps({m:run(m) for m in ('delay','inject')},sort_keys=True))
