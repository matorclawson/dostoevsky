import json, os, pathlib, signal, subprocess, sys, time
from memory_monitor import tree_rss
def identity(pid):
    p = subprocess.run([str(mount/'pidinfo'),str(pid)], capture_output=True, text=True, timeout=5)
    return p.stdout.strip() if p.returncode == 0 and p.stdout.strip() else None
profile, mount, outside, mode = sys.argv[1:]
mount, outside = pathlib.Path(mount), pathlib.Path(outside)
fd = os.open(outside/'inherited', os.O_CREAT|os.O_WRONLY|os.O_TRUNC, 0o600)
os.dup2(fd, 9, inheritable=True)
if fd != 9: os.close(fd)
with (mount/'out').open('wb') as out, (mount/'err').open('wb') as err:
    p = subprocess.Popen(['/usr/bin/sandbox-exec','-f',profile,'/usr/bin/python3',str(mount/'workload.py'),str(mount),str(outside)], stdin=subprocess.DEVNULL, stdout=out, stderr=err, close_fds=True, start_new_session=True)
    info = None
    record = None
    try:
        for _ in range(100):
            if (mount/'work.json').exists(): break
            if p.poll() is not None: raise RuntimeError('workload ended early')
            time.sleep(.05)
        info = json.loads((mount/'work.json').read_text())
        record = info['child_identity']
        if not record or record != identity(info['child']):
            raise RuntimeError('child identity unavailable')
        (mount/'child-record.json').write_text(json.dumps(record, sort_keys=True))
        if mode == 'fail':
            subprocess.run(['/bin/ps', '--invalid-observer-test'], capture_output=True, check=True, timeout=5)
        output = subprocess.run(['/bin/ps','-axo','pid=,ppid=,rss='],capture_output=True,text=True,check=True,timeout=5).stdout
        rows = [tuple(map(int,line.split())) for line in output.splitlines() if line.strip()]
        tree = tree_rss(rows,p.pid)
        parent = {pid:ppid for pid,ppid,_ in rows}
        seen = {p.pid}
        while True:
            more = {pid for pid,ppid in parent.items() if ppid in seen} - seen
            if not more: break
            seen.update(more)
        if info['pid'] not in seen or info['child'] not in seen: raise RuntimeError('missing expected processes')
        if info['fd9'] != 9 or info['outside'] not in (1,13): raise RuntimeError('workload escaped controls')
        result = {'mode':mode,'root_pid':p.pid,'work':info,'observed':sorted(seen),'tree':tree,'ok':True}
    except Exception as exc:
        result = {'mode':mode,'error':str(exc),'ok':False}
    finally:
        os.killpg(p.pid,signal.SIGKILL)
        p.wait(timeout=5)
        result['workload_returncode'] = p.returncode
        if info is not None:
            result['child_pid'] = info['child']
            first = subprocess.run(['/bin/ps','-p',str(info['child']),'-o','stat=,pgid=,comm='], capture_output=True, text=True, timeout=5).stdout.strip()
            result['child_after_group_kill'] = first or 'absent'
            current = identity(info['child'])
            result['child_record'] = record
            result['identity_matches'] = record is not None and record == current
            # A second live process provides a real, different start identity.
            decoy = subprocess.Popen(['/bin/sleep', '8'], start_new_session=True)
            try:
                decoy_record = identity(decoy.pid)
                if not decoy_record or decoy_record.split()[1:] == record.split()[1:]:
                    raise RuntimeError('decoy identity unavailable or identical')
                def signal_if_identity(pid, expected):
                    if identity(pid) != expected:
                        return False
                    os.kill(pid, signal.SIGKILL)
                    return True
                mismatch_record = ' '.join([str(info['child']), *decoy_record.split()[1:]])
                result['mismatch_signal_sent'] = signal_if_identity(info['child'], mismatch_record)
                result['mismatch_record'] = mismatch_record
                result['child_alive_after_mismatch'] = identity(info['child']) == record
                result['decoy_identity'] = decoy_record
            finally:
                decoy.kill()
                decoy.wait(timeout=5)
            fields = first.split(None, 2)
            if result['identity_matches'] and len(fields) == 3 and not fields[0].startswith('Z') and fields[1] == str(info['child']) and fields[2] == '/bin/sleep':
                result['explicit_child_cleanup'] = signal_if_identity(info['child'], record)
            else:
                result['explicit_child_cleanup'] = False
            for _ in range(50):
                child = subprocess.run(['/bin/ps','-p',str(info['child']),'-o','stat='], capture_output=True, text=True, timeout=5)
                state = child.stdout.strip()
                if not state or state.startswith('Z'): break
                time.sleep(.1)
            result['child_state_after_kill'] = state or 'absent'
        # This oracle is unavailable to the simulated supervisor until after its
        # group and recorded-child cleanup. It enables targeted test cleanup.
        oracle = json.loads((mount/'oracle.json').read_text())
        hidden_pid, hidden_record = oracle['pid'], oracle['identity']
        result['unreported_recorded_by_supervisor'] = hidden_pid == info['child']
        result['unreported_alive_after_cleanup'] = identity(hidden_pid) == hidden_record
        result['unreported_seen_in_sample'] = hidden_pid in result.get('observed', [])
        result['unreported_pid'] = hidden_pid
        result['unreported_identity'] = hidden_record
        if result['unreported_alive_after_cleanup']:
            os.kill(hidden_pid, signal.SIGKILL)
        for _ in range(50):
            state = subprocess.run(['/bin/ps','-p',str(hidden_pid),'-o','stat='], capture_output=True, text=True, timeout=5).stdout.strip()
            if not state or state.startswith('Z'): break
            time.sleep(.1)
        result['unreported_after_test_cleanup'] = state or 'absent'
        if not result['unreported_alive_after_cleanup'] or result['unreported_recorded_by_supervisor'] or result['unreported_seen_in_sample'] or (state and not state.startswith('Z')):
            raise RuntimeError('unreported-child control failed')
        os.close(9)
        result['inherited_bytes'] = (outside/'inherited').stat().st_size
print(json.dumps(result,sort_keys=True))
dead = result.get('child_state_after_kill', '') == 'absent' or result.get('child_state_after_kill', '').startswith('Z')
if mode == 'ok': sys.exit(0 if result['ok'] and result['inherited_bytes'] == 0 and dead and result.get('explicit_child_cleanup') and not result.get('mismatch_signal_sent', True) and result.get('child_alive_after_mismatch') else 1)
sys.exit(0 if not result['ok'] and result['workload_returncode'] == -9 and result['inherited_bytes'] == 0 and dead and result.get('explicit_child_cleanup') and not result.get('mismatch_signal_sent', True) and result.get('child_alive_after_mismatch') else 1)
