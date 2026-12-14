#!/usr/bin/env python3
"""Bind a preliminary SciFact run manifest to exact files, without approving a run."""
import argparse
import datetime
import hashlib
import json
import os
import stat
import re
from pathlib import Path

ROLES = frozenset(('schedule', 'documents', 'queries', 'qrels', 'document_vectors',
                   'query_vectors', 'qdrant_binary', 'chroma_binding', 'dependency_lock',
                   'model_inventory', 'qdrant_baseline_inventory', 'chroma_baseline_inventory',
                   'qdrant_readback', 'chroma_readback', 'qdrant_copy_check', 'qdrant_link',
                   'chroma_copy_check', 'chroma_link', 'environment'))


# Fixed by the experiment and its existing canonical preparation receipts.
PINNED_SHA256 = {
    'model_inventory': 'f753033dff6488871e42e970309c5a197b5a3934c0905cc8b852236c73eba565',
    'qdrant_binary': 'f2b95d1c938433cb249685a2f194db5621bce953890e3e12643e24b31c56cb74',
    'chroma_binding': 'e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a',
    'dependency_lock': '5804e605925f563fcfab5ff703be7552a55b82d9c4baf8406561a72ad1c4ed0d',
    'documents': 'bcb266241b6c749fe993de0353d1ce95cc3b9fbd47b86d356ba54acab09ccfd4',
    'queries': 'd7c7e6451a8ea46e3b02c30be57ecbf79d3e3a0bbb7fe04d0d74858a53431feb',
    'qrels': 'ad0f3edbb039406f0bbaee01fc566ea6a36ccab1cf2ebdbda5520b1de39634f7',
    'schedule': 'c8210de174442df42c9f389e5d40ca663adcff75cef82ea53ecb2c1bae4df7b2',
    'document_vectors': 'b0d1ab877793c173b86f2a48377de2a60ba572d22de4776839511a7952414178',
    'query_vectors': 'fce53eee53f4dbe75750e1efd09a67de88e63755c093ed4db131e2147938a1ce',
}


def validate_pins(artifacts):
    for role, expected in PINNED_SHA256.items():
        if artifacts[role]['sha256'] != expected:
            raise ValueError(f'{role} does not match the preregistered SHA-256')


def fingerprint(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        before = os.fstat(f.fileno())
        if not stat.S_ISREG(before.st_mode):
            raise ValueError(f'artifact is not a regular file: {path}')
        for block in iter(lambda: f.read(1024 * 1024), b''):
            h.update(block)
        after = os.fstat(f.fileno())
    if (before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns) != (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns):
        raise ValueError(f'artifact changed while hashing: {path}')
    return {'path': str(path), 'bytes': before.st_size, 'sha256': h.hexdigest()}


def verify_model_files(inventory_path, parent):
    """Verify inventory entries relative to an explicitly selected model parent."""
    parent = parent.resolve(strict=True)
    if not parent.is_dir():
        raise ValueError('model parent must be a directory')
    entries = {}
    for line in inventory_path.read_text(encoding='utf-8').splitlines():
        match = re.fullmatch(r'([0-9a-f]{64})  (model/[A-Za-z0-9_./-]+)', line)
        if not match:
            raise ValueError('invalid model inventory entry')
        digest, name = match.groups()
        parts = Path(name).parts
        if any(part in ('.', '..') for part in name.split('/')) or name in entries:
            raise ValueError('duplicate or unsafe model inventory path')
        path = parent.joinpath(*parts).resolve(strict=True)
        if parent not in path.parents:
            raise ValueError('model inventory path escapes parent')
        record = fingerprint(path)
        if record['sha256'] != digest:
            raise ValueError(f'model artifact hash mismatch: {name}')
        entries[name] = record
    if not entries:
        raise ValueError('empty model inventory')
    return entries


def validate_readback(receipt, engine):
    expected = {'status': 'verified', 'collection': 'scifact_benchmarks',
                'count': 5183, 'dimension': 384,
                'documents_sha256': PINNED_SHA256['documents'],
                'document_vectors_sha256': PINNED_SHA256['document_vectors']}
    if engine == 'chroma':
        expected.update(queries_sha256=PINNED_SHA256['queries'],
                        query_vectors_sha256=PINNED_SHA256['query_vectors'],
                        version='1.5.9', tolerance=1e-5)
    elif engine == 'qdrant':
        expected.update(tolerance=1e-5)
        server = receipt.get('server')
        if not isinstance(server, dict) or server.get('version') != '1.20.3' or server.get('commit') != '0e7061a7ad2e0660ca7507ad154eb2e95e6f51c6':
            raise ValueError('qdrant readback server identity mismatch')
    else:
        raise ValueError('unknown readback engine')
    for key, value in expected.items():
        if type(receipt.get(key)) is not type(value) or receipt[key] != value:
            raise ValueError(f'{engine} readback {key} mismatch')


def validate_environment(receipt):
    """Check inventory assertions; this cannot establish actual lock ownership."""
    if receipt.get('host') != 'ENG-UK-0006' or receipt.get('data_dir') != '/Users/Shared/zeo':
        raise ValueError('environment host or data directory mismatch')
    if not isinstance(receipt.get('platform'), str) or not receipt['platform'].startswith('macOS-') or 'arm64' not in receipt['platform']:
        raise ValueError('environment platform mismatch')
    try:
        utc = datetime.datetime.fromisoformat(receipt['utc'])
    except (KeyError, TypeError, ValueError):
        raise ValueError('environment timestamp invalid') from None
    if utc.tzinfo is None or utc.utcoffset() != datetime.timedelta(0):
        raise ValueError('environment timestamp must be UTC')
    disk = receipt.get('disk_bytes')
    floor = receipt.get('min_free_bytes')
    if (not isinstance(disk, dict) or any(type(disk.get(k)) is not int or disk[k] < 0 for k in ('total', 'used', 'free'))
            or disk['total'] == 0 or disk['free'] > disk['total'] or disk['used'] > disk['total']
            or type(floor) is not int or floor < 50 * 1024**3 or disk['free'] < floor
            or receipt.get('free_floor_met') is not True):
        raise ValueError('environment disk floor invalid')
    if type(receipt.get('cpu_count')) is not int or receipt['cpu_count'] < 1:
        raise ValueError('environment cpu count invalid')
    if not isinstance(receipt.get('lock_receipt'), str) or not receipt['lock_receipt'].strip():
        raise ValueError('environment lock reference missing')
    commands = receipt.get('commands')
    if not isinstance(commands, list):
        raise ValueError('environment commands missing')
    for argv in (['uname', '-a'], ['uptime'], ['sysctl', '-n', 'hw.memsize'], ['df', '-k', '/Users/Shared/zeo']):
        matches = [x for x in commands if isinstance(x, dict) and x.get('argv') == argv]
        if len(matches) != 1 or type(matches[0].get('exit_code')) is not int or matches[0]['exit_code'] != 0 or not isinstance(matches[0].get('stdout'), str) or not matches[0]['stdout'].strip():
            raise ValueError(f'environment command failed or missing: {argv}')


def validate_baseline_link(link, copy, artifacts, engine):
    if engine not in ('chroma', 'qdrant'):
        raise ValueError('unknown baseline engine')
    expected = {'schema': 'scifact-baseline-readback-link-v1', 'engine': engine,
                'copy_check_sha256': artifacts[engine + '_copy_check']['sha256'],
                'baseline_inventory_sha256': artifacts[engine + '_baseline_inventory']['sha256'],
                'readback_sha256': artifacts[engine + '_readback']['sha256']}
    for key, value in expected.items():
        if link.get(key) != value:
            raise ValueError(f'{engine} link {key} mismatch')
    if type(link.get('server_exit')) is not int or link['server_exit'] not in (0, 143):
        raise ValueError(f'{engine} link server exit invalid')
    if (copy.get('status') != 'verified' or copy.get('inventory_sha256') != expected['baseline_inventory_sha256']
            or type(copy.get('file_count')) is not int or copy['file_count'] < 1
            or not isinstance(copy.get('source'), str) or not isinstance(copy.get('copy'), str)
            or not copy['source'] or not copy['copy'] or copy['source'] == copy['copy']):
        raise ValueError(f'{engine} copy check invalid')


def validate_chroma_link(link, copy, artifacts):
    """Keep the existing validation entry point for prior fixture users."""
    validate_baseline_link(link, copy, artifacts, 'chroma')


def read_bound_json(artifact):
    path = Path(artifact['path'])
    value = json.loads(path.read_text(encoding='utf-8'))
    if not isinstance(value, dict) or fingerprint(path) != artifact:
        raise ValueError(f'invalid or changed JSON artifact: {path}')
    return value


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--harness-commit', required=True)
    p.add_argument('--artifact', action='append', default=[], metavar='ROLE=PATH')
    p.add_argument('--model-parent', type=Path, required=True, help='directory containing inventory paths under model/')
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', a.harness_commit):
        p.error('harness commit must be a full lowercase git object ID')
    artifacts = {}
    for arg in a.artifact:
        role, sep, name = arg.partition('=')
        if not sep or role not in ROLES or role in artifacts or not name:
            p.error('unknown, duplicate or malformed artifact role')
        path = Path(name).resolve(strict=True)
        if not path.is_file():
            p.error(f'artifact is not a regular file: {path}')
        artifacts[role] = fingerprint(path)
    if set(artifacts) != ROLES:
        p.error('missing roles: ' + ', '.join(sorted(ROLES - artifacts.keys())))
    try:
        validate_pins(artifacts)
        inventory = Path(artifacts['model_inventory']['path'])
        for engine in ('qdrant', 'chroma'):
            receipt_path = Path(artifacts[engine + '_readback']['path'])
            receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
            if not isinstance(receipt, dict):
                raise ValueError(f'{engine} readback must be an object')
            validate_readback(receipt, engine)
            if fingerprint(receipt_path) != artifacts[engine + '_readback']:
                raise ValueError(f'{engine} readback changed during validation')
        for engine in ('qdrant', 'chroma'):
            link = read_bound_json(artifacts[engine + '_link'])
            copy = read_bound_json(artifacts[engine + '_copy_check'])
            validate_baseline_link(link, copy, artifacts, engine)
        validate_environment(read_bound_json(artifacts['environment']))
        model_files = verify_model_files(inventory, a.model_parent)
        if fingerprint(inventory) != artifacts['model_inventory']:
            raise ValueError('model inventory changed during verification')
    except ValueError as error:
        p.error(str(error))
    # Exclusive creation prevents overwriting an earlier declaration. Hashes alone
    # do not prove baseline integrity, effective settings, or execution readiness.
    with a.out.open('x', encoding='utf-8') as out:
        json.dump({'schema': 'scifact-artifact-binding-v1', 'status': 'preliminary',
                   'harness_commit': a.harness_commit, 'artifacts': artifacts, 'model_files': model_files}, out,
                  indent=2, sort_keys=True, allow_nan=False)
        out.write('\n')


if __name__ == '__main__':
    raise SystemExit('Historical ENG-UK receipt tool disabled; Linux gate-job binding is not yet implemented.')
