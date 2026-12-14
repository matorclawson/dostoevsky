#!/usr/bin/env python3
"""Check a copied, regular-file-only gate archive against a known manifest hash.

This checks copy integrity; it does not authenticate the host, job or inputs.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import stat

parser = argparse.ArgumentParser()
parser.add_argument('archive', type=Path)
parser.add_argument('manifest_sha256')
args = parser.parse_args()
if not re.fullmatch(r'[0-9a-f]{64}', args.manifest_sha256):
    parser.error('manifest hash must be 64 lowercase hexadecimal digits')
root = args.archive
if root.is_symlink() or not root.is_dir():
    raise ValueError('archive must be a real directory')
marks = {'.zeo-ready', '.zeo-archive.sha256', '.zeo-archive.tree'}
for name in marks:
    p = root / name
    if p.is_symlink() or not p.is_file():
        raise ValueError(f'missing or invalid {name}')
manifest = (root / '.zeo-archive.sha256').read_bytes()
if hashlib.sha256(manifest).hexdigest() != args.manifest_sha256:
    raise ValueError('manifest digest mismatch')
tree = []
files = []
def traversal_error(error):
    raise error


for base, dirs, names in os.walk(root, followlinks=False, onerror=traversal_error):
    for name in dirs + names:
        p = Path(base) / name
        rel = p.relative_to(root).as_posix()
        if '\n' in rel or '\\' in rel:
            raise ValueError('unsupported archive filename')
        if rel in {'.zeo-ready', '.zeo-archive.sha256'}:
            continue
        mode = p.lstat().st_mode
        if stat.S_ISDIR(mode):
            tree.append(f'd ./{rel}\n')
        elif stat.S_ISREG(mode):
            if rel != '.zeo-archive.tree':
                tree.append(f'f ./{rel}\n')
            files.append((rel, p))
        else:
            raise ValueError(f'unsupported archive entry: {rel}')
expected_tree = ''.join(sorted(tree, key=lambda s: s.encode())).encode()
if expected_tree != (root / '.zeo-archive.tree').read_bytes():
    raise ValueError('archive tree mismatch')
lines = []
for rel, p in sorted(files, key=lambda pair: ('./' + pair[0]).encode()):
    digest = hashlib.sha256()
    before = p.lstat()
    if not stat.S_ISREG(before.st_mode):
        raise ValueError(f'archive file is not regular: {rel}')
    fd = os.open(p, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as f:
        opened = os.fstat(f.fileno())
        if not stat.S_ISREG(opened.st_mode) or (before.st_dev, before.st_ino) != (opened.st_dev, opened.st_ino):
            raise ValueError(f'archive file changed before open: {rel}')
        for block in iter(lambda: f.read(1024 * 1024), b''):
            digest.update(block)
        after = os.fstat(f.fileno())
        if (opened.st_size, opened.st_mtime_ns, opened.st_ctime_ns) != (after.st_size, after.st_mtime_ns, after.st_ctime_ns):
            raise ValueError(f'archive file changed while reading: {rel}')
    lines.append(f'{digest.hexdigest()}  ./{rel}\n')
if ''.join(lines).encode() != manifest:
    raise ValueError('archive file manifest mismatch')
print('archive integrity verified; job and host identity not authenticated')
