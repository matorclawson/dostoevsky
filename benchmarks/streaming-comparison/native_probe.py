#!/usr/bin/env python3
"""Sequential native publish and offset-read correctness probe, not a benchmark."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import time


def run(adapter, count, sent, received, clock=time.monotonic_ns):
    if type(count) is not int or count < 1:
        raise ValueError('count must be positive')
    offsets = set()
    for sequence in range(count):
        payload = b'dostoevsky-probe:' + sequence.to_bytes(8, 'big')
        digest = hashlib.sha256(payload).hexdigest()
        before = clock()
        offset = adapter.publish(payload)
        acknowledged = clock()
        if type(offset) is not int or offset < 0 or offset in offsets:
            raise ValueError('invalid or repeated acknowledged offset')
        offsets.add(offset)
        sent.write(json.dumps({'sequence': sequence, 'payload_sha256': digest,
                               'offset': offset, 'publish_start_ns': before,
                               'ack_ns': acknowledged}) + '\n')
        sent.flush()
        read_start = clock()
        observed = adapter.read(offset)
        read_end = clock()
        if type(observed) is not bytes or observed != payload:
            raise ValueError('read payload differs from sent bytes')
        received.write(json.dumps({'sequence': sequence,
                                   'payload_sha256': hashlib.sha256(observed).hexdigest(),
                                   'offset': offset, 'read_start_ns': read_start,
                                   'read_end_ns': read_end}) + '\n')
        received.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--addr', required=True)
    parser.add_argument('--count', type=int, required=True)
    parser.add_argument('--out', type=Path, required=True, help='new output directory')
    args = parser.parse_args()
    token = os.environ['DOSTOEVSKY_TOKEN']
    # Reuse this checkout's existing native adapter and client; callers must bind their identities.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'clients' / 'python'))
    from adapters import Native
    args.out.mkdir()
    with (args.out / 'sent.jsonl').open('x') as sent, (args.out / 'received.jsonl').open('x') as received:
        adapter = Native(args.addr, token, 1)
        try:
            run(adapter, args.count, sent, received)
        finally:
            adapter.close()


if __name__ == '__main__':
    main()
