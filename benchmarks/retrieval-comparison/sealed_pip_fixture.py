#!/usr/bin/env python3
"""Gate-only, single-wheel feasibility probe; not an installer or isolation boundary."""
import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from sealed_reference_input import sealed_input

PIP_SHA = '382ff9f685ee3bc25864f820aa50505825f10f5458ffff07e30a6d96e5715cab'
WHEEL_SHA = '7422df25243767b9877031a2248cb14d09ddac9beee846f4cef3d5c9191d488f'
WHEEL_NAME = 'certifi-2026.11.20-py3-none-any.whl'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pip-wheel', type=Path, required=True)
    parser.add_argument('--certifi-wheel', type=Path, required=True)
    parser.add_argument('--scratch', type=Path, required=True)
    args = parser.parse_args()
    if not sys.platform.startswith('linux'):
        parser.error('Linux is required')
    with tempfile.TemporaryDirectory(prefix='sealed-pip-fixture-', dir=args.scratch) as tmp, ExitStack() as stack:
        root = Path(tmp)
        pip_fd = stack.enter_context(sealed_input(args.pip_wheel, PIP_SHA, 4 * 1024 * 1024))
        wheel_fd = stack.enter_context(sealed_input(args.certifi_wheel, WHEEL_SHA, 1024 * 1024))
        links = root / 'links'
        links.mkdir()
        (links / WHEEL_NAME).symlink_to(f'/proc/self/fd/{wheel_fd}')
        requirements = root / 'requirements.txt'
        requirements.write_text(f'certifi==2026.11.20 --hash=sha256:{WHEEL_SHA}\n', encoding='utf-8')
        target = root / 'target'
        target.mkdir()
        # Python -I ignores PYTHONPATH; explicitly add the inherited sealed pip wheel.
        bootstrap = ('import sys; sys.path.insert(0, sys.argv[1]); '
                     'from pip._internal.cli.main import main; sys.exit(main(sys.argv[2:]))')
        env = {'PATH': os.defpath, 'TMPDIR': str(root), 'HOME': str(root),
               'PIP_CONFIG_FILE': os.devnull, 'PIP_DISABLE_PIP_VERSION_CHECK': '1',
               'PIP_NO_INPUT': '1'}
        subprocess.run([sys.executable, '-I', '-c', bootstrap, f'/proc/self/fd/{pip_fd}',
                        'install', '--no-index', '--no-deps', '--no-cache-dir', '--no-compile',
                        '--only-binary', ':all:', '--require-hashes', '--find-links', str(links),
                        '--target', str(target), '-r', str(requirements)],
                       env=env, pass_fds=(pip_fd, wheel_fd), timeout=60, check=True)
        check = ('import sys; sys.path.insert(0, sys.argv[1]); import certifi; '
                 'assert certifi.__version__ == "2026.11.20"; print(certifi.__version__)')
        subprocess.run([sys.executable, '-I', '-c', check, str(target)], env=env, timeout=10, check=True)
        print('sealed pip fixture passed; symlink and process were not protected', flush=True)


if __name__ == '__main__':
    main()
