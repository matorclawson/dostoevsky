#!/usr/bin/env python3
"""Exercise release archive ordering, membership, checksum and contract cleanliness."""
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

SOURCE = Path(__file__).resolve().parent / 'release.sh'


def main():
    with tempfile.TemporaryDirectory(prefix='dost-release-test-') as directory:
        root = Path(directory)
        for name in ('LICENSE', 'README.md', 'CHANGELOG.md', 'VERSION', 'Makefile'):
            (root / name).write_text(name + '\n', encoding='utf-8')
        for name in ('examples', 'scripts', 'docs', 'benchmarks', 'clients', 'contracts', 'rust', 'cmd/plots'):
            (root / name).mkdir(parents=True, exist_ok=True)
            (root / name / 'tracked.txt').write_text(name + '\n', encoding='utf-8')
        shutil.copy2(SOURCE, root / 'scripts' / 'release.sh')
        stub = root / 'fake-make'
        stub.write_text('#!/bin/sh\nexit 0\n', encoding='utf-8')
        stub.chmod(0o755)
        env = dict(os.environ, MAKE=str(stub), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM='1')
        def run(*args, ok=True):
            result = subprocess.run(args, cwd=root, env=env, capture_output=True, text=True)
            if (result.returncode == 0) != ok:
                raise AssertionError((args, result.returncode, result.stdout, result.stderr))
            return result
        run('git', 'init', '-q')
        run('git', 'add', '.')
        run('git', '-c', 'user.name=Release Test', '-c', 'user.email=release-test@example.invalid',
            'commit', '-qm', 'fixture')
        run('sh', 'scripts/release.sh', '0.0.0')
        archive = root / 'dist' / 'dostoevsky-0.0.0.tar.gz'
        first = archive.read_bytes()
        run('sh', 'scripts/release.sh', '0.0.0')
        assert archive.read_bytes() == first, 'release archive changed across identical builds'
        with tarfile.open(archive, 'r:gz') as tar:
            assert 'dostoevsky-0.0.0/cmd/plots/tracked.txt' in tar.getnames()
        (root / 'contracts' / 'untracked.md').write_text('not released\n', encoding='utf-8')
        denied = run('sh', 'scripts/release.sh', '0.0.0', ok=False)
        assert 'contracts/ differs from what git tracks' in denied.stderr
        archive.write_bytes(first + b'corrupt')
        denied = run('sh', 'scripts/release.sh', '0.0.0', 'verify', ok=False)
        assert 'checksum mismatch' in denied.stderr
    print('PASS release archive determinism, plots, dirty contracts and checksum refusal')


if __name__ == '__main__':
    main()
