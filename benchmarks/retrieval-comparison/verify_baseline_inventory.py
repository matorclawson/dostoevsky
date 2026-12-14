#!/usr/bin/env python3
"""Recheck a stopped baseline against an existing inventory; does not prove quiescence."""
import argparse
import hashlib
import json
import os
import stat
from pathlib import Path


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', type=Path, required=True)
    p.add_argument('--inventory', type=Path, required=True)
    p.add_argument('--receipt', type=Path, required=True)
    a = p.parse_args()
    with a.receipt.open('x') as out:
        result = {'status': 'failed', 'root': str(a.root), 'inventory': str(a.inventory)}
        try:
            raw = a.inventory.read_bytes()
            expected = json.loads(raw)['inventory']
            result['inventory_sha256'] = hashlib.sha256(raw).hexdigest()
            root = a.root.lstat()
            if not stat.S_ISDIR(root.st_mode):
                raise ValueError('baseline root is not a directory')
            actual = []
            def traversal_error(error):
                raise error

            for parent, dirs, files in os.walk(a.root, followlinks=False, onerror=traversal_error):
                for name in sorted(dirs + files):
                    path = Path(parent) / name
                    info = path.lstat()
                    rel = path.relative_to(a.root).as_posix()
                    if info.st_dev != root.st_dev:
                        raise ValueError(f'filesystem crossing: {rel}')
                    if stat.S_ISDIR(info.st_mode):
                        actual.append({'path': rel, 'type': 'directory'})
                    elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                        h = hashlib.sha256()
                        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
                        with os.fdopen(fd, 'rb') as src:
                            before = os.fstat(src.fileno())
                            identity = lambda s: (s.st_dev, s.st_ino, s.st_mode, s.st_nlink, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
                            if not stat.S_ISREG(before.st_mode) or identity(info) != identity(before):
                                raise ValueError(f'file changed before reading: {rel}')
                            for block in iter(lambda: src.read(1024 * 1024), b''):
                                h.update(block)
                            after = os.fstat(src.fileno())
                        if identity(before) != identity(after):
                            raise ValueError(f'file changed while reading: {rel}')
                        actual.append({'path': rel, 'type': 'file', 'size': info.st_size, 'sha256': h.hexdigest()})
                    else:
                        raise ValueError(f'link, hard link or special file: {rel}')
            actual.sort(key=lambda item: item['path'])
            if not actual or actual != expected:
                raise ValueError('baseline differs from inventory')
            if a.inventory.read_bytes() != raw:
                raise ValueError('inventory changed during verification')
            result.update(status='verified', entries=len(actual), files=sum(x['type'] == 'file' for x in actual))
        except Exception as error:
            result['error'] = f'{type(error).__name__}: {error}'
            raise
        finally:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')


if __name__ == '__main__':
    main()
