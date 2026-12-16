import json
import tempfile
import unittest
from pathlib import Path
from check_delivery import check


class DeliveryTest(unittest.TestCase):
    def test_integrity(self):
        with tempfile.TemporaryDirectory() as d:
            sent, received = Path(d) / 'sent', Path(d) / 'received'
            rows = [{'sequence': n, 'payload_sha256': str(n) * 64} for n in range(3)]
            def write(path, values):
                path.write_text(''.join(json.dumps(x) + '\n' for x in values))
            write(sent, rows)
            write(received, rows)
            self.assertEqual(check(sent, received, 3)['count'], 3)
            for bad in (rows[:-1], rows + [rows[-1]], rows[::-1],
                        [rows[0], dict(rows[1], payload_sha256='a' * 64), rows[2]],
                        [rows[0], dict(rows[1], sequence=True), rows[2]]):
                write(received, bad)
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    check(sent, received, 3)
            write(sent, rows[:-1])
            write(received, rows[:-1])
            with self.assertRaisesRegex(ValueError, 'expected count'):
                check(sent, received, 3)
            write(sent, rows)
            write(received, rows)
            for invalid in (True, 0, -1):
                with self.assertRaises(ValueError):
                    check(sent, received, invalid)
            write(received, rows)
            write(sent, rows[1:])
            with self.assertRaises(ValueError):
                check(sent, received, 3)
            write(sent, rows)
            received.write_text('{"sequence":0,"sequence":0,"payload_sha256":"' + '0' * 64 + '"}\n')
            with self.assertRaises(ValueError):
                check(sent, received, 3)


if __name__ == '__main__':
    unittest.main()
