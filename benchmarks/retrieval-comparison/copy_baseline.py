#!/usr/bin/env python3
"""Copy a quiescent baseline into a new directory and verify content isolation.

Run under the host lock after the baseline service is stopped. This checks file
content and inode separation, not that the store is valid or cannot be mutated.
"""
import argparse
import hashlib
import json
import os
import shutil
import stat
import time
from pathlib import Path


def digest(path, expected):
    h = hashlib.sha256()
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as f:
        before = os.fstat(f.fileno())
        identity = lambda s: (s.st_dev, s.st_ino, s.st_mode, s.st_nlink, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
        if not stat.S_ISREG(before.st_mode) or identity(before) != identity(expected):
            raise ValueError(f'file changed before reading: {path}')
        for block in iter(lambda: f.read(1024 * 1024), b''):
            h.update(block)
        if identity(os.fstat(f.fileno())) != identity(before):
            raise ValueError(f'file changed while reading: {path}')
    return h.hexdigest()


def inventory(root):
    root_stat = root.lstat()
    if not stat.S_ISDIR(root_stat.st_mode):
        raise ValueError('root must be a directory, not a link')
    records, identities = [], set()
    def traversal_error(error):
        raise error

    for parent, dirs, files in os.walk(root, followlinks=False, onerror=traversal_error):
        for name in sorted(dirs + files):
            path = Path(parent) / name
            info = path.lstat()
            rel = path.relative_to(root).as_posix()
            if info.st_dev != root_stat.st_dev:
                raise ValueError(f'filesystem crossing: {rel}')
            if stat.S_ISDIR(info.st_mode):
                records.append({'path': rel, 'type': 'directory'})
            elif stat.S_ISREG(info.st_mode):
                if info.st_nlink != 1:
                    raise ValueError(f'hard-linked file: {rel}')
                identities.add((info.st_dev, info.st_ino))
                records.append({'path': rel, 'type': 'file', 'size': info.st_size, 'sha256': digest(path, info)})
            else:
                raise ValueError(f'link or special file: {rel}')
    return sorted(records, key=lambda x: x['path']), identities


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--source', type=Path, required=True)
    p.add_argument('--destination', type=Path, required=True)
    p.add_argument('--receipt', type=Path, required=True)
    a = p.parse_args()
    source = a.source.absolute()
    dest = a.destination.absolute()
    if source.is_symlink() or not source.is_dir():
        p.error('source must be an existing non-symlink directory')
    source = source.resolve()
    dest = dest.parent.resolve(strict=True) / dest.name
    receipt = a.receipt.parent.resolve(strict=True) / a.receipt.name
    if source == dest or source in dest.parents or dest in source.parents or source == receipt or source in receipt.parents or dest == receipt or dest in receipt.parents:
        p.error('source, destination and receipt must be separate')
    with receipt.open('x', encoding='utf-8') as out:
        result = {'status': 'failed', 'source': str(source), 'destination': str(dest)}
        try:
            before, src_ids = inventory(source)
            start = time.monotonic_ns()
            shutil.copytree(source, dest, symlinks=True)
            result['copy_elapsed_ns'] = time.monotonic_ns() - start
            copied, dest_ids = inventory(dest)
            after, after_ids = inventory(source)
            if before != after or src_ids != after_ids:
                raise ValueError('source changed during copy')
            if before != copied:
                raise ValueError('copy inventory differs')
            if src_ids & dest_ids:
                raise ValueError('source and copy share an inode')
            result.update(status='verified', inventory=before, file_count=len(src_ids))
        except Exception as error:
            result['error'] = f'{type(error).__name__}: {error}'
            raise
        finally:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')


if __name__ == '__main__':
    main()
