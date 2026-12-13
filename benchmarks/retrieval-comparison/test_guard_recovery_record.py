import json
import os
from pathlib import Path
import tempfile
import unittest

from guard_recovery_record import create_record


class RecordTests(unittest.TestCase):
    def test_exclusive_unknown_and_validation(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            root = Path(base)
            path = create_record(root, 'job-1', 'test-host', 'a' * 64)
            record = json.loads((path / 'record.json').read_text())
            self.assertEqual(record['decision'], 'unknown')
            self.assertEqual(record['job_id'], 'job-1')
            with self.assertRaises(FileExistsError):
                create_record(root, 'job-1', 'test-host', 'a' * 64)
            for job, host, digest in [('../bad', 'host', 'a' * 64), ('ok', '', 'a' * 64),
                                      ('ok', 'host', 'bad')]:
                with self.assertRaises(ValueError):
                    create_record(root, job, host, digest)
            self.assertEqual(json.loads((path / 'record.json').read_text()), record)


if __name__ == '__main__':
    unittest.main()
