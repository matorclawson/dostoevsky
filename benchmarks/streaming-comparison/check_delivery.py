#!/usr/bin/env python3
"""Check synthetic streaming send and receive records for exact delivery.

Inputs are JSONL objects with nonnegative integer `sequence` and a lowercase
SHA-256 `payload_sha256`. This tool checks supplied records, not broker durability.
"""
import argparse
import hashlib
import json
import re
from pathlib import Path


def load(path):
    raw = path.read_bytes()
    def unique(pairs):
        obj = {}
        for key, value in pairs:
            if key in obj:
                raise ValueError(f'duplicate key: {key}')
            obj[key] = value
        return obj
    records = []
    for number, line in enumerate(raw.splitlines(), 1):
        try:
            obj = json.loads(line, object_pairs_hook=unique)
        except (ValueError, UnicodeError) as error:
            raise ValueError(f'{path}:{number}: invalid JSON') from error
        if (not isinstance(obj, dict) or type(obj.get('sequence')) is not int or
                obj['sequence'] < 0 or not isinstance(obj.get('payload_sha256'), str) or
                re.fullmatch(r'[0-9a-f]{64}', obj['payload_sha256']) is None):
            raise ValueError(f'{path}:{number}: invalid record')
        records.append((obj['sequence'], obj['payload_sha256']))
    return raw, records


def check(sent_path, received_path, expected_count):
    if type(expected_count) is not int or expected_count < 1:
        raise ValueError('expected count must be positive')
    sent_bytes, sent = load(sent_path)
    received_bytes, received = load(received_path)
    if len(sent) != expected_count:
        raise ValueError('sent count differs from expected count')
    if [sequence for sequence, _ in sent] != list(range(expected_count)):
        raise ValueError('sent sequence must be nonempty and contiguous from zero')
    if received != sent:
        raise ValueError('received sequence or payload differs from sent records')
    return {'count': len(sent), 'sent_sha256': hashlib.sha256(sent_bytes).hexdigest(),
            'received_sha256': hashlib.sha256(received_bytes).hexdigest(),
            'scope': 'supplied records only; not broker or durability evidence'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sent', type=Path, required=True)
    parser.add_argument('--received', type=Path, required=True)
    parser.add_argument('--expected-count', type=int, required=True)
    args = parser.parse_args()
    print(json.dumps(check(args.sent, args.received, args.expected_count), sort_keys=True))


if __name__ == '__main__':
    main()
