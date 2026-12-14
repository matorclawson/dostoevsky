import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from paired_bootstrap import compare
from score_run import score


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.paths = [root / n for n in ('docs', 'queries', 'qrels', 'a', 'b')]
        self.data = [b'd1\nd2\n', b'q1\tquery\n', b'q1\td1\t1\n',
                     b'q1\td1\t1\nq1\td2\t2\n', b'q1\td2\t1\nq1\td1\t2\n']
        for path, data in zip(self.paths, self.data):
            path.write_bytes(data)

    def tearDown(self):
        self.tmp.cleanup()

    def test_score_reads_each_input_once(self):
        original = Path.read_bytes
        counts = {p: 0 for p in self.paths}
        def changing(path):
            counts[path] += 1
            return original(path) if counts[path] == 1 else b'changed\n'
        with patch.object(Path, 'read_bytes', changing):
            result = score(*self.paths[:4])
        self.assertEqual([counts[p] for p in self.paths[:4]], [1, 1, 1, 1])
        self.assertEqual(result['inputs']['sha256']['qrels'], hashlib.sha256(self.data[2]).hexdigest())
        self.assertEqual(result['mean']['ndcg@10'], 1.0)

    def test_bootstrap_rejects_changed_judgments(self):
        original = Path.read_bytes
        counts = {p: 0 for p in self.paths}
        def changing(path):
            counts[path] += 1
            if path == self.paths[2] and counts[path] == 2:
                return b'q1\td2\t1\n'
            return original(path)
        with patch.object(Path, 'read_bytes', changing):
            with self.assertRaisesRegex(ValueError, 'canonical inputs changed'):
                compare(*self.paths, seed=1, repetitions=10, confidence=.95)

    def test_bootstrap_unchanged_inputs(self):
        result = compare(*self.paths, seed=1, repetitions=10, confidence=.95)
        self.assertLess(result['results']['ndcg@10']['mean_difference_b_minus_a'], 0)


if __name__ == '__main__':
    unittest.main()
