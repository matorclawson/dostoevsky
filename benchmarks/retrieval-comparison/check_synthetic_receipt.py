#!/usr/bin/env python3
"""Diagnostic stdout validation only; does not authenticate or admit a run."""
import argparse
import json
import sys

from synthetic_fixture_receipt import validate_cell, validate_setup

MAX_STDOUT = 1024 * 1024


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='kind', required=True)
    sub.add_parser('setup')
    cell = sub.add_parser('cell')
    cell.add_argument('--snapshot', required=True)
    cell.add_argument('--phrases', required=True, type=int)
    cell.add_argument('--limit', required=True, type=int)
    args = parser.parse_args()
    try:
        raw = sys.stdin.buffer.read(MAX_STDOUT + 1)
        if len(raw) > MAX_STDOUT:
            raise ValueError('stdout exceeds diagnostic limit')
        text = raw.decode('utf-8', errors='strict')
        if args.kind == 'setup':
            result = validate_setup(text)
        else:
            result = validate_cell(text, args.snapshot, args.phrases, args.limit)
    except (ValueError, UnicodeError) as error:
        print(f'invalid fixture stdout: {error}', file=sys.stderr)
        return 1
    print(json.dumps({'status': 'syntactically-valid', 'kind': args.kind,
                      'diagnostic_only': True, **result}, sort_keys=True))
    return 0


if __name__ == '__main__':
    sys.exit(main())
