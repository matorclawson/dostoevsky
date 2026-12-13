import hashlib
import unittest

from synthetic_fixture_receipt import validate_setup


class SetupReceiptTests(unittest.TestCase):
    def test_complete_output_and_partial_or_changed_records(self):
        body = b'quartz cobalt marker\n'
        digest = hashlib.sha256(body).hexdigest()
        lines = ['fixture-v1\tkey\tlength\tbody-sha256\trevision-id']
        for index in range(1000):
            key = f'probe/record/{index:04}'
            lines.append(f'record\t{key}\t{len(body)}\t{digest}\t{key}/a/{digest}')
        lines.append('snapshot\ttoken')
        receipt = '\n'.join(lines) + '\n'
        self.assertEqual(validate_setup(receipt)['snapshot'], 'token')
        for bad in (lines[:-2] + lines[-1:], lines[:5] + lines[6:],
                    lines[:2] + [lines[1]] + lines[3:], lines[:-1] + ['snapshot\t']):
            with self.subTest(length=len(bad)), self.assertRaises(ValueError):
                validate_setup('\n'.join(bad) + '\n')


if __name__ == '__main__':
    unittest.main()
