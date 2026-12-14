#!/usr/bin/env python3
"""Prepare deterministic Dostoevsky ingest artifacts or verify a dedicated populated store."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from validate_inputs import identifier


def digest(data):
    return hashlib.sha256(data).hexdigest()


def rows(corpus, documents):
    ids = documents.read_text(encoding='utf-8').splitlines()
    if not ids or any(not identifier(x) for x in ids) or len(ids) != len(set(ids)):
        raise ValueError('invalid document IDs')
    found = []
    for line in corpus.read_text(encoding='utf-8').splitlines():
        row = json.loads(line)
        if not isinstance(row, dict) or not all(isinstance(row.get(k), str) for k in ('id', 'title', 'text')):
            raise ValueError('invalid corpus row')
        found.append(row)
    if [row['id'] for row in found] != ids:
        raise ValueError('corpus IDs differ from document list or order')
    return found


def record(row):
    # The hash of the canonical ID makes arbitrary dataset IDs safe engine components.
    component = digest(row['id'].encode('utf-8'))
    key = 'bench/docs/' + component
    content = (row['title'] + '\n' + row['text']).encode('utf-8')
    if len(content) > 1_000_000:
        raise ValueError('document exceeds engine size limit: ' + row['id'])
    sha = digest(content)
    return key, key + '/r1/' + sha, content


def prepare(corpus, documents, out):
    data = rows(corpus, documents)
    out = out.resolve()
    if any(c in str(out) for c in '\t\r\n'):
        raise ValueError('output path contains a manifest delimiter')
    out.mkdir()
    (out / 'docs').mkdir()
    with (out / 'manifest.tsv').open('x', encoding='utf-8') as manifest, (out / 'mapping.tsv').open('x', encoding='utf-8') as mapping:
        for row in data:
            key, revision, content = record(row)
            path = out / 'docs' / (key.rsplit('/', 1)[1] + '.txt')
            with path.open('xb') as dest:
                dest.write(content)
            manifest.write(f'{revision}\t{digest(content)}\t{path}\t1\tdocs/{path.name}\n')
            mapping.write(f"{key}\t{row['id']}\n")
    (out / 'preparation.json').write_text(json.dumps({'corpus_sha256': digest(corpus.read_bytes()), 'documents_sha256': digest(documents.read_bytes()), 'manifest_sha256': digest((out / 'manifest.tsv').read_bytes()), 'mapping_sha256': digest((out / 'mapping.tsv').read_bytes()), 'count': len(data), 'construction': 'UTF-8 title + newline + text; no truncation'}, indent=2) + '\n', encoding='utf-8')


def verify(corpus, documents, mapping, binary, store, out):
    data = rows(corpus, documents)
    expected_mapping = ''.join(f"{record(row)[0]}\t{row['id']}\n" for row in data).encode('utf-8')
    if mapping.read_bytes() != expected_mapping:
        raise ValueError('mapping differs from canonical construction')
    expected = {}
    for row in data:
        key, revision, content = record(row)
        if revision in expected:
            raise ValueError('duplicate revision')
        expected[revision] = (key, content)
    def run(args):
        result = subprocess.run([binary, 'mem', *args, '--store', str(store)], capture_output=True, check=False)
        if result.returncode:
            raise ValueError(f'engine command failed ({result.returncode}): {result.stderr.decode(errors="replace")}')
        return result.stdout
    listing = json.loads(run(['ids']))
    if not isinstance(listing, list) or len(listing) != len(expected):
        raise ValueError('store record count differs from corpus')
    keys = json.loads(run(['keys', '--prefix', 'bench/docs']))
    expected_keys = {key for key, _ in expected.values()}
    if (not isinstance(keys, list) or len(keys) != len(expected_keys)
            or any(not isinstance(item, dict) or item.get('key') not in expected_keys
                   or item.get('current_order') != 1 or item.get('versions') != 1 for item in keys)
            or len({item['key'] for item in keys}) != len(expected_keys)):
        raise ValueError('store keys differ from canonical mapping')
    seen = set()
    for item in listing:
        if not isinstance(item, dict) or item.get('id') not in expected or item.get('order') != 1 or item['id'] in seen:
            raise ValueError('unexpected or duplicate store record')
        revision = item['id']
        seen.add(revision)
        content = expected[revision][1]
        if item.get('sha256') != digest(content) or run(['get', revision + '/1']) != content:
            raise ValueError('stored content mismatch: ' + revision)
    receipt = {'corpus_sha256': digest(corpus.read_bytes()), 'documents_sha256': digest(documents.read_bytes()), 'mapping_sha256': digest(mapping.read_bytes()), 'count': len(data), 'store': str(store), 'binary': binary, 'verification': 'complete ids listing, per-record get bytes and complete key listing'}
    with out.open('x', encoding='utf-8') as dest:
        json.dump(receipt, dest, indent=2)
        dest.write('\n')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest='command', required=True)
    for name in ('prepare', 'verify'):
        s = sub.add_parser(name)
        s.add_argument('--corpus', type=Path, required=True)
        s.add_argument('--documents', type=Path, required=True)
        s.add_argument('--out', type=Path, required=True)
        if name == 'verify':
            s.add_argument('--mapping', type=Path, required=True)
            s.add_argument('--bin', required=True)
            s.add_argument('--store', type=Path, required=True)
    a = p.parse_args()
    try:
        if a.command == 'prepare':
            prepare(a.corpus, a.documents, a.out)
        else:
            verify(a.corpus, a.documents, a.mapping, a.bin, a.store, a.out)
    except (ValueError, TypeError, OSError, UnicodeError) as error:
        p.exit(1, f'ingest {a.command} failed (output may be incomplete): {error}\n')


if __name__ == '__main__':
    main()
