#!/usr/bin/env python3
"""Stage and offline-test one native Node tarball; never publish it."""
import argparse
import json
import os
import sys

import npm_tarballs_built as common
import node_package_staged as staging


def verify_members(files, addons):
    expected = {'package/' + name for name in staging.PLAIN}
    expected.update('package/prebuilds/' + platform + '/dostoevsky.node' for platform in addons)
    paths = [item['path'] for item in files]
    if len(paths) != len(expected) or set(paths) != expected:
        raise common.Failed('tarball member set differs from the staged native package')
    for item in files:
        for platform, digest in addons.items():
            if item['path'] == 'package/prebuilds/' + platform + '/dostoevsky.node' and item['sha256'] != digest:
                raise common.Failed('packed addon does not match its input: ' + platform)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--into', required=True, help='empty output directory')
    parser.add_argument('--addon', required=True, action='append', metavar='SYSTEM=FILE')
    parser.add_argument('--npm', default='npm')
    parser.add_argument('--node', default='node')
    args = parser.parse_args()
    out = os.path.abspath(args.into)
    if os.path.exists(out) and os.listdir(out):
        parser.error('output directory must be empty')
    work = os.path.join(out, 'work')
    os.makedirs(work)
    env = common.offline(work)
    env['TMPDIR'] = work
    try:
        source = common.run(['git', '-C', common.ROOT, 'rev-parse', 'HEAD', 'HEAD^{tree}']).splitlines()
        if len(source) != 2 or common.run(['git', '-C', common.ROOT, 'status', '--porcelain']).strip():
            raise common.Failed('source must be a clean Git checkout')
        with open(os.path.join(common.ROOT, 'rust', 'Cargo.lock'), 'rb') as f:
            lock_hash = common.sha256(f.read())
        addons = {}
        for addon in args.addon:
            platform, separator, filename = addon.partition('=')
            if not separator or not platform or not filename or platform in addons:
                raise common.Failed('addons must have distinct SYSTEM=FILE labels')
            with open(filename, 'rb') as f:
                addons[platform] = common.sha256(f.read())
        stage = os.path.join(work, 'stage')
        command = [sys.executable, os.path.join(common.ROOT, 'scripts', 'node_package_staged.py'), '--into', stage]
        for addon in args.addon:
            command.extend(['--addon', addon])
        common.run(command, env=env)
        for platform, digest in addons.items():
            with open(os.path.join(stage, 'prebuilds', platform, 'dostoevsky.node'), 'rb') as f:
                if common.sha256(f.read()) != digest:
                    raise common.Failed('staged addon does not match its input: ' + platform)
        common.renamed(stage, 'dostoevsky')
        packed = json.loads(common.run([args.npm, 'pack', '--json', '--pack-destination', out], cwd=stage, env=env))
        if len(packed) != 1:
            raise common.Failed('npm pack did not produce exactly one tarball')
        filename = packed[0].get('filename', '')
        if not filename or os.path.basename(filename) != filename:
            raise common.Failed('invalid npm tarball filename')
        path = os.path.join(out, filename)
        before = common.described(path)
        with open(os.path.join(common.ROOT, 'VERSION')) as f:
            expected_version = f.read().strip()
        if (before['name'] != 'dostoevsky' or before['private'] or
                before['version'] != expected_version or packed[0].get('integrity') != before['integrity']):
            raise common.Failed('tarball identity, version or npm integrity mismatch')
        verify_members(before['files'], addons)
        app = os.path.join(work, 'app')
        os.makedirs(app)
        with open(os.path.join(app, 'package.json'), 'w') as f:
            json.dump({'name': 'release-smoke', 'version': '0.0.0', 'private': True}, f)
        common.run([args.npm, 'install', '--no-save', path], cwd=app, env=env)
        program = os.path.join(app, 'use.js')
        with open(program, 'w') as f:
            f.write(common.ADDON_USE)
        if common.run([args.node, program, 'dostoevsky'], cwd=app, env=env).strip() != 'ok':
            raise common.Failed('installed addon smoke failed')
        if common.described(path) != before:
            raise common.Failed('tarball changed during installation')
        if (common.run(['git', '-C', common.ROOT, 'status', '--porcelain']).strip() or
                common.run(['git', '-C', common.ROOT, 'rev-parse', 'HEAD', 'HEAD^{tree}']).splitlines() != source):
            raise common.Failed('source changed during packaging')
        record = {'published': False, 'source_commit': source[0], 'source_tree': source[1],
                  'cargo_lock_sha256': lock_hash, 'addon_sha256': addons, 'tarball': before,
                  'npm_pack_integrity': packed[0]['integrity'],
                  'offline_install_and_smoke': 'passed',
                  'node': common.version([args.node, '--version']),
                  'npm': common.version([args.npm, '--version'])}
        with open(os.path.join(out, 'RECEIPT.json'), 'w') as f:
            json.dump(record, f, indent=2, sort_keys=True)
            f.write('\n')
        print(path)
        return 0
    except (common.Failed, OSError, ValueError, KeyError) as error:
        print('node_release_tarball: %s' % error, file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
