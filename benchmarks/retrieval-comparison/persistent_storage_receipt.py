#!/usr/bin/env python3
"""Account for named, stopped service data directories without following links."""
import argparse
import datetime
import json
import os
from pathlib import Path
import stat

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--root', action='append', nargs=2, metavar=('NAME', 'PATH'), required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
if len({name for name, _ in a.root}) != len(a.root):
    p.error('duplicate root names')
# Resolve parents before scanning so the receipt cannot alter a measured tree.
output = a.out.parent.resolve(strict=True) / a.out.name
for name, raw in a.root:
    root = Path(raw)
    if not root.is_absolute() or root.is_symlink() or not root.is_dir():
        p.error(f'{name}: root must be an absolute non-symlink directory')
    resolved = root.resolve(strict=True)
    if output == resolved or resolved in output.parents:
        p.error(f'{name}: output must be outside every measured root')
seen = set()
results = []
for name, raw in a.root:
    path = Path(raw)
    if not path.is_absolute() or path.is_symlink() or not path.is_dir():
        p.error(f'{name}: root must be an absolute non-symlink directory')
    root_stat = path.stat()
    total = {'name': name, 'path': str(path), 'device': root_stat.st_dev, 'files': 0, 'directories': 0,
             'hardlink_aliases': 0, 'logical_file_bytes': 0, 'allocated_bytes': 0}
    pending = [path]
    while pending:
        current = pending.pop()
        before = current.lstat()
        if before.st_dev != root_stat.st_dev:
            raise ValueError(f'filesystem boundary: {current}')
        if stat.S_ISLNK(before.st_mode):
            raise ValueError(f'symlink rejected: {current}')
        identity = (before.st_dev, before.st_ino)
        if identity in seen:
            if stat.S_ISREG(before.st_mode):
                total['hardlink_aliases'] += 1
                continue
            raise ValueError(f'repeated directory or overlapping roots: {current}')
        seen.add(identity)
        if stat.S_ISDIR(before.st_mode):
            total['directories'] += 1
            with os.scandir(current) as entries:
                pending.extend(Path(entry.path) for entry in entries)
        elif stat.S_ISREG(before.st_mode):
            total['files'] += 1
            total['logical_file_bytes'] += before.st_size
        else:
            raise ValueError(f'unsupported file type: {current}')
        total['allocated_bytes'] += before.st_blocks * 512
        after = current.lstat()
        if (before.st_ino, before.st_size, before.st_mtime_ns) != (after.st_ino, after.st_size, after.st_mtime_ns):
            raise ValueError(f'path changed while accounting: {current}')
    results.append(total)
result = {'utc': datetime.datetime.now(datetime.timezone.utc).isoformat(), 'roots': results,
          'total_logical_file_bytes': sum(x['logical_file_bytes'] for x in results),
          'total_allocated_bytes': sum(x['allocated_bytes'] for x in results),
          'boundary': 'stopped quiescent service roots only; logical bytes count regular files once by inode; allocated bytes use st_blocks*512 including directories; no model, binaries, client or other paths; APFS sharing and snapshots can make allocated blocks differ from physical exclusive usage'}
with a.out.open('x') as out:
    json.dump(result, out, indent=2, allow_nan=False)
    out.write('\n')
