import hashlib
import unittest

from synthetic_fixture_receipt import validate_setup, validate_cell


class SetupReceiptTests(unittest.TestCase):
    def test_cell_requires_declared_settings_and_complete_receipt(self):
        receipt = ('receipt-v1\nsnapshot\ttoken\nphrases\t8\nphrase-bytes\tquartz\n'
                   'prefix\tprobe/\nrank\tbm25\nlive-only\tfalse\nlimit\t0\n'
                   'candidate-depth\t200\nphrase-count-each\t200\nphrase-total-each\t1000\n'
                   'fused-count\t0\nfused-total\t200\nordered-result-sha256\t' + 'a' * 64 + '\n')
        self.assertEqual(validate_cell(receipt, 'token', 8, 0)['ordered_result_sha256'], 'a' * 64)
        for bad in (receipt.replace('fused-total\t200', 'fused-total\t201'),
                    receipt + 'limit\t0\n', receipt.replace('snapshot\ttoken', 'snapshot\tother'),
                    receipt.replace('a' * 64, 'invalid')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                validate_cell(bad, 'token', 8, 0)
        with self.assertRaises(ValueError):
            validate_cell(receipt, 'token', 2, 0)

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
