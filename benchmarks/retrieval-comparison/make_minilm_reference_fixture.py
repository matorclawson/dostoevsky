#!/usr/bin/env python3
"""Recreate the historical synthetic MiniLM text inputs, without inference."""
import argparse
import hashlib
import json
from pathlib import Path

EXPECTED = {
    'corpus.jsonl': 'b16b7988cb0bd4fa0d465c3f02538139499c700afaa460139bb5cd309ec7b516',
    'queries.tsv': 'f40dd73d2af72ce160facf97157fcda9633f3c1002627daedf8055f6f1038282',
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new output directory')
    args = parser.parse_args()
    rows = [{'id': 'doc-a', 'title': 'Alpha', 'text': 'short text'},
            {'id': 'doc-b', 'title': 'Beta', 'text': 'word ' * 400}]
    files = {
        'corpus.jsonl': ''.join(json.dumps(row) + '\n' for row in rows).encode('utf-8'),
        'documents.txt': b'doc-a\ndoc-b\n',
        'queries.tsv': b'q-a\talpha query\nq-b\tbeta query\n',
    }
    hashes = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    if any(hashes[name] != digest for name, digest in EXPECTED.items()):
        raise ValueError('reconstructed text does not match historical reference')
    args.out.mkdir()
    for name, data in files.items():
        (args.out / name).write_bytes(data)
    (args.out / 'fixture-sha256.json').write_text(json.dumps(hashes, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
