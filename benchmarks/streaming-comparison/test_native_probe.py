import io
import json
import unittest
from native_probe import TopicAdapter, run


class Fake:
    def __init__(self): self.rows = []
    def publish(self, payload):
        self.rows.append(payload)
        return len(self.rows) - 1
    def read(self, offset): return self.rows[offset]


class ProbeTest(unittest.TestCase):
    def test_explicit_topic_and_nonempty_refusal(self):
        class Client:
            def __init__(self): self.calls = []; self.occupied = False
            def read(self, topic, partition, offset):
                self.calls.append(('read', topic, partition, offset))
                return object() if self.occupied else None
            def publish(self, topic, payload):
                self.calls.append(('publish', topic, payload))
                return type('Receipt', (), {'offset': 4, 'partition': 0})()
        client = Client()
        adapter = TopicAdapter(client, 'bench-isolated')
        self.assertEqual(adapter.publish(b'x'), 4)
        self.assertEqual(client.calls, [('read', 'bench-isolated', 0, 0), ('publish', 'bench-isolated', b'x')])
        class WrongPartition(Client):
            def publish(self, topic, payload):
                return type('Receipt', (), {'offset': 4, 'partition': 1})()
        with self.assertRaisesRegex(ValueError, 'unexpected partition'):
            TopicAdapter(WrongPartition(), 'bench-isolated').publish(b'x')
        class BooleanPartition(Client):
            def publish(self, topic, payload):
                return type('Receipt', (), {'offset': 4, 'partition': False})()
        with self.assertRaisesRegex(ValueError, 'unexpected partition'):
            TopicAdapter(BooleanPartition(), 'bench-isolated').publish(b'x')
        client.occupied = True
        with self.assertRaisesRegex(ValueError, 'not empty'):
            TopicAdapter(client, 'bench-occupied')
        with self.assertRaises(ValueError):
            TopicAdapter(client, '')

    def test_records_real_payload_and_boundaries(self):
        sent, received = io.StringIO(), io.StringIO()
        clock = iter(range(100)).__next__
        run(Fake(), 3, sent, received, clock)
        a = [json.loads(s) for s in sent.getvalue().splitlines()]
        b = [json.loads(s) for s in received.getvalue().splitlines()]
        self.assertEqual([x['sequence'] for x in a], [0, 1, 2])
        for x, y in zip(a, b):
            self.assertEqual((x['offset'], x['payload_sha256']), (y['offset'], y['payload_sha256']))
            self.assertLess(x['publish_start_ns'], x['ack_ns'])
            self.assertLess(x['ack_ns'], y['read_start_ns'])
            self.assertLess(y['read_start_ns'], y['read_end_ns'])

    def test_failure_stops_without_false_received_record(self):
        class Corrupt(Fake):
            def read(self, offset): return b'wrong'
        sent, received = io.StringIO(), io.StringIO()
        with self.assertRaises(ValueError): run(Corrupt(), 1, sent, received)
        self.assertEqual(len(sent.getvalue().splitlines()), 1)
        self.assertEqual(received.getvalue(), '')
        class Duplicate(Fake):
            def publish(self, payload):
                super().publish(payload)
                return 0
        with self.assertRaises(ValueError): run(Duplicate(), 2, io.StringIO(), io.StringIO())


if __name__ == '__main__': unittest.main()
