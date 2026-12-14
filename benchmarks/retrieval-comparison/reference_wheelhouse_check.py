#!/usr/bin/env python3
"""Verify the preliminary offline MiniLM reference wheelhouse before installation."""
import argparse
import hashlib
from pathlib import Path

MANIFEST_SHA256 = '245337df143a174e3cb3886a40d5ca2449b1b5090122d8bbc094369827a9429f'
REQUIREMENTS_SHA256 = 'ea11bdd8fbacf7f6756c559e845984e142d3d28d036483b6ad44093fcc1e330c'
PIP_SHA256 = '382ff9f685ee3bc25864f820aa50505825f10f5458ffff07e30a6d96e5715cab'


def digest(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f'not a regular file: {path}')
    with path.open('rb') as src:
        return hashlib.file_digest(src, 'sha256').hexdigest()


def verify(wheels, bootstrap):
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
    if requirements_bytes.decode('utf-8') != ''.join(expected_requirements):
        raise ValueError('requirements do not match manifest')
    return len(names)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--wheels', type=Path, required=True)
    parser.add_argument('--bootstrap', type=Path, required=True)
    args = parser.parse_args()
    print(f'verified {verify(args.wheels, args.bootstrap)} candidate wheels and pip bootstrap')


if __name__ == '__main__':
    main()
