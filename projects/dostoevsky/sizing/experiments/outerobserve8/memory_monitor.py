"""Sample a process tree's summed RSS; it is not a host-memory bound."""
import os
import subprocess


def tree_rss(rows, root):
    """Sum KiB RSS for root and descendants from (pid, ppid, rss_kib) rows."""
    children = {}
    rss = {}
    for pid, ppid, kib in rows:
        if pid in rss or pid <= 0 or ppid < 0 or kib < 0:
            raise ValueError('invalid process listing')
        rss[pid] = kib
        children.setdefault(ppid, []).append(pid)
    if root not in rss:
        raise ValueError('runner missing from process listing')
    seen, pending = set(), [root]
    while pending:
        pid = pending.pop()
        if pid in seen:
            raise ValueError('cycle in process listing')
        seen.add(pid)
        pending.extend(children.get(pid, ()))
    return {'process_count': len(seen), 'rss_bytes': sum(rss[pid] for pid in seen) * 1024}


def snapshot():
    proc = subprocess.run(['/bin/ps', '-axo', 'pid=,ppid=,rss='], capture_output=True, text=True, check=True, timeout=5)
    rows = [tuple(map(int, line.split())) for line in proc.stdout.splitlines() if line.strip()]
    if any(len(row) != 3 for row in rows):
        raise ValueError('unexpected ps output')
    return tree_rss(rows, os.getpid())
