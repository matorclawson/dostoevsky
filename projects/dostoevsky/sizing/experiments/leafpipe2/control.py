import json, os, pathlib, select, signal, subprocess, sys, time
root = pathlib.Path(sys.argv[1]); helper = root/'pidinfo'
def ident(pid):
    p = subprocess.run([str(helper), str(pid)], capture_output=True, text=True, timeout=3)
    return p.stdout.strip() if p.returncode == 0 else None

def guardian():
    mode = sys.argv[3]; fd = int(sys.argv[4]); out = root/'allowed'/mode
    leaf = subprocess.Popen(['/usr/bin/sandbox-exec', '-f', str(root/'leaf.sb'), sys.executable, '-c', "import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(30)", str(out/'ready')], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True)
    (out/'leaf').write_text(str(leaf.pid))
    # The guardian alone owns and reaps the direct child. Even if it exits between
    # poll and kill, its unreaped zombie reserves the PID until wait().
    readable, _, _ = select.select([fd], [], [], 10)
    data = os.read(fd, 1) if readable else b''
    reason = 'command' if data == b'X' else ('eof' if readable else 'timeout')
    already = leaf.poll()
    sent = False
    if already is None:
        try: os.kill(leaf.pid, signal.SIGKILL); sent = True
        except ProcessLookupError: pass
    rc = leaf.wait(timeout=5)
    (out/'result').write_text(json.dumps(dict(reason=reason, sent=sent, exit=rc)))
    os.close(fd)

def supervisor():
    mode = sys.argv[3]; out = root/'allowed'/mode
    readfd, writefd = os.pipe()
    g = subprocess.Popen([sys.executable, __file__, str(root), 'guardian', mode, str(readfd)], pass_fds=(readfd,), close_fds=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    os.close(readfd); (out/'guardian').write_text(str(g.pid))
    if mode == 'leak':
        leak = subprocess.Popen([sys.executable, '-c', "import pathlib,sys,time; pathlib.Path(sys.argv[1]).write_text('ready'); time.sleep(15); pathlib.Path(sys.argv[2]).write_text('ended')", str(out/'leaker-ready'), str(out/'leaker-ended')], pass_fds=(writefd,), close_fds=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while not (out/'leaker-ready').exists():
            if leak.poll() is not None: raise RuntimeError('leaker failed')
            time.sleep(.01)
    while not (out/'ready').exists():
        if g.poll() is not None: raise RuntimeError('guardian failed')
        time.sleep(.02)
    (out/'supervisor-ready').write_text('ready')
    if mode == 'normal':
        while not (out/'proceed').exists(): time.sleep(.02)
        os.write(writefd, b'X'); os.close(writefd); g.wait(timeout=5)
    else:
        time.sleep(20)

def run(mode):
    out = root/'allowed'/mode; out.mkdir()
    p = subprocess.Popen([sys.executable, __file__, str(root), 'supervisor', mode], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True)
    try:
        for _ in range(250):
            if (out/'supervisor-ready').exists(): break
            if p.poll() is not None: raise RuntimeError('supervisor failed')
            time.sleep(.02)
        else: raise RuntimeError('readiness timeout')
        pid = int((out/'leaf').read_text()); before = ident(pid)
        if not before: raise RuntimeError('missing leaf identity')
        started = time.monotonic()
        if mode in ('death','leak'): os.kill(p.pid, signal.SIGKILL)
        else: (out/'proceed').write_text('go')
        p.wait(timeout=5)
        held_alive = None
        if mode == 'leak':
            time.sleep(.3)
            held_alive = ident(pid) == before and not (out/'result').exists()
        for _ in range(800):
            if (out/'result').exists(): break
            time.sleep(.02)
        elapsed = time.monotonic()-started
        holder_open_at_cleanup = not (out/'leaker-ended').exists() if mode == 'leak' else None
        result = json.loads((out/'result').read_text()); result.update(elapsed=elapsed, holder_open_at_cleanup=holder_open_at_cleanup); result.update(leaf_pid=pid, identity_before=before, identity_after=ident(pid), supervisor_exit=p.returncode, held_alive=held_alive)
        assert result['reason'] == ('timeout' if mode == 'leak' else ('eof' if mode == 'death' else 'command')) and result['sent'] and result['exit'] == -9 and result['identity_after'] is None and (mode != 'leak' or (held_alive and holder_open_at_cleanup)), result
        if mode == 'leak':
            for _ in range(400):
                if (out/'leaker-ended').exists(): break
                time.sleep(.02)
            else: raise RuntimeError('holder did not exit')
        return result
    finally:
        if p.poll() is None: p.kill(); p.wait()
if len(sys.argv) > 2:
    if sys.argv[2] == 'guardian': guardian()
    elif sys.argv[2] == 'supervisor': supervisor()
else:
    print(json.dumps({mode:run(mode) for mode in ('normal','death','leak')}, sort_keys=True))
