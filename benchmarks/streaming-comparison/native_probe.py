#!/usr/bin/env python3
"""Sequential native publish and offset-read correctness probe, not a benchmark."""
import argparse
import hashlib
import json
import os
from pathlib import Path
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



class TopicAdapter:
    """Bind one client to a caller-supplied topic; freshness check is not a lock."""
    def __init__(self, client, topic):
        if not topic:
            raise ValueError('topic must be nonempty')
        self.client, self.topic = client, topic
        if client.read(topic, 0, 0) is not None:
            raise ValueError('topic is not empty at offset zero')

    def publish(self, payload):
        receipt = self.client.publish(self.topic, payload)
        if type(receipt.partition) is not int or receipt.partition != 0:
            raise ValueError('publish acknowledged on unexpected partition')
        return receipt.offset

    def read(self, offset):
        record = self.client.read(self.topic, 0, offset)
        if record is None:
            raise LookupError('acknowledged offset is unavailable')
        return record.value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--addr', required=True)
    parser.add_argument('--count', type=int, required=True)
    parser.add_argument('--topic', required=True, help='fresh dedicated topic on an isolated server')
    parser.add_argument('--out', type=Path, required=True, help='new output directory')
    args = parser.parse_args()
    if args.count < 1:
        parser.error('--count must be positive')
    token = os.environ['DOSTOEVSKY_TOKEN']
    # Callers must bind the client identity and isolate the server and topic.
    from dostoevsky_client.native import NativeClient
    host, port = args.addr.rsplit(':', 1)
    args.out.mkdir()
    with (args.out / 'sent.jsonl').open('x') as sent, (args.out / 'received.jsonl').open('x') as received:
        client = NativeClient((host, int(port)), token)
        try:
            run(TopicAdapter(client, args.topic), args.count, sent, received)
        finally:
            client.close()


if __name__ == '__main__':
    main()
