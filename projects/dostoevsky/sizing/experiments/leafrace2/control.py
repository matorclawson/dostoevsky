import json, os, pathlib, signal, subprocess, sys, time
root = pathlib.Path(sys.argv[1]); helper = root/'pidinfo'
def info(pid):
    p = subprocess.run([str(helper), str(pid)], capture_output=True, text=True, timeout=3)
    return p.stdout.strip().split() if p.returncode == 0 else None
def until(fn):
    for _ in range(250):
        value = fn()
        if value: return value
        time.sleep(.02)
    raise RuntimeError('timed out')
def run(mode):
    out=root/'allowed'/mode; out.mkdir()
    script="import pathlib,sys,time; p=pathlib.Path(sys.argv[1]); (p/'ready').write_text('ready');\nwhile not (p/'finish').exists(): time.sleep(.01)\n"
    leaf=subprocess.Popen(['/usr/bin/sandbox-exec','-f',str(root/'leaf.sb'),sys.executable,'-c',script,str(out)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True)
    try:
        until(lambda: (out/'ready').exists())
        before=info(leaf.pid)
        if not before: raise RuntimeError('missing identity')
        first=leaf.poll()
        if first is not None: raise RuntimeError('child ended before check')
        (out/'finish').write_text('exit')
        # Darwin SZOMB is 5. Do not call poll/wait until after the signal in
        # the race case: the sole parent must leave the exited child unreaped.
        samples=[]
        def zombie_sample():
            v=info(leaf.pid); samples.append(v)
            return v if v and v[3]=='5' else None
        try: zombie=until(zombie_sample)
        except RuntimeError: raise RuntimeError('zombie observations: '+repr(samples[:4])+ ' ... '+repr(samples[-4:]))
        if zombie[:3] != before[:3]: raise RuntimeError('identity changed')
        if mode=='race':
            try: os.kill(leaf.pid,signal.SIGKILL); signal_result='sent'
            except ProcessLookupError: signal_result='ESRCH'
            rc=leaf.wait(timeout=5)
        else:
            rc=leaf.poll(); signal_result='not-sent'
        after=info(leaf.pid)
        result=dict(pid=leaf.pid, before=before, zombie=zombie, signal=signal_result, exit=rc, after=after)
        if rc != 0 or after is not None: raise RuntimeError(str(result))
        return result
    finally:
        if leaf.poll() is None: leaf.kill(); leaf.wait(timeout=5)
print(json.dumps({mode:run(mode) for mode in ('early','race')},sort_keys=True))
