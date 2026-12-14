#!/usr/bin/env python3
"""Verify the preliminary offline MiniLM reference wheelhouse before installation."""
import argparse
from contextlib import contextmanager
import hashlib
import shutil
import tempfile
from pathlib import Path

MANIFEST_SHA256 = '245337df143a174e3cb3886a40d5ca2449b1b5090122d8bbc094369827a9429f'
REQUIREMENTS_SHA256 = 'ea11bdd8fbacf7f6756c559e845984e142d3d28d036483b6ad44093fcc1e330c'
PIP_SHA256 = '382ff9f685ee3bc25864f820aa50505825f10f5458ffff07e30a6d96e5715cab'


def digest(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f'not a regular file: {path}')
    with path.open('rb') as src:
        return hashlib.file_digest(src, 'sha256').hexdigest()


def verify(wheels, bootstrap, *, strict=False):
    manifest = wheels / 'SHA256SUMS'
    requirements = bootstrap / 'exact-requirements.txt'
    pip = bootstrap / 'pip-26.1.2-py3-none-any.whl'
    if manifest.is_symlink() or requirements.is_symlink():
        raise ValueError('manifest or requirements is a symlink')
    manifest_bytes = manifest.read_bytes()
    requirements_bytes = requirements.read_bytes()
    if (hashlib.sha256(manifest_bytes).hexdigest() != MANIFEST_SHA256 or
            hashlib.sha256(requirements_bytes).hexdigest() != REQUIREMENTS_SHA256):
        raise ValueError('manifest or requirements hash differs')
    if digest(pip) != PIP_SHA256:
        raise ValueError('pip bootstrap hash differs')
    names = set()
    expected_requirements = []
    for line in manifest_bytes.decode('utf-8').splitlines():
        sha, name = line.split('  ', 1)
        if len(sha) != 64 or any(c not in '0123456789abcdef' for c in sha):
            raise ValueError('invalid manifest hash')
        if Path(name).name != name or not name.endswith('.whl') or name in names:
            raise ValueError('invalid or duplicate wheel filename')
        names.add(name)
        parts = name.split('-')
        if len(parts) < 5:
            raise ValueError('invalid wheel filename')
        expected_requirements.append(f'{parts[0].replace("_", "-")}=={parts[1]} --hash=sha256:{sha}\n')
        if digest(wheels / name) != sha:
            raise ValueError(f'wheel hash differs: {name}')
    if len(names) != 33 or {p.name for p in wheels.glob('*.whl')} != names:
        raise ValueError('wheel inventory differs')
    if strict and ({p.name for p in wheels.iterdir()} != names | {'SHA256SUMS'} or
                   {p.name for p in bootstrap.iterdir()} != {'exact-requirements.txt', 'pip-26.1.2-py3-none-any.whl'}):
        raise ValueError('snapshot directory inventory differs')
    if requirements_bytes.decode('utf-8') != ''.join(expected_requirements):
        raise ValueError('requirements do not match manifest')
    return len(names)


@contextmanager
def snapshot_inputs(wheels, bootstrap, scratch_root):
    """Copy and verify the candidate; the caller must protect it while in use."""
    manifest_bytes = (wheels / 'SHA256SUMS').read_bytes()
    if hashlib.sha256(manifest_bytes).hexdigest() != MANIFEST_SHA256:
        raise ValueError('manifest hash differs')
    names = []
    for line in manifest_bytes.decode('utf-8').splitlines():
        _, name = line.split('  ', 1)
        if Path(name).name != name or not name.endswith('.whl') or name in names:
            raise ValueError('invalid or duplicate wheel filename')
        names.append(name)
    with tempfile.TemporaryDirectory(prefix='reference-wheels-', dir=scratch_root) as directory:
        root = Path(directory)
        wheel_copy = root / 'wheels'
        boot_copy = root / 'bootstrap'
        wheel_copy.mkdir()
        boot_copy.mkdir()
        (wheel_copy / 'SHA256SUMS').write_bytes(manifest_bytes)
        for name in names:
            shutil.copyfile(wheels / name, wheel_copy / name)
        for name in ('exact-requirements.txt', 'pip-26.1.2-py3-none-any.whl'):
            shutil.copyfile(bootstrap / name, boot_copy / name)
        verify(wheel_copy, boot_copy, strict=True)
        yield wheel_copy, boot_copy
        verify(wheel_copy, boot_copy, strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--wheels', type=Path, required=True)
    parser.add_argument('--bootstrap', type=Path, required=True)
    args = parser.parse_args()
    print(f'verified {verify(args.wheels, args.bootstrap)} candidate wheels and pip bootstrap')


if __name__ == '__main__':
    main()
