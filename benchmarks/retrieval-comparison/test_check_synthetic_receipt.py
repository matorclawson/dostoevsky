import hashlib
import json
import subprocess
import sys
from pathlib import Path
import unittest


class ReceiptCommandTests(unittest.TestCase):
    def test_setup_command_validates_complete_manifest(self):
        script = Path(__file__).with_name('check_synthetic_receipt.py')
        digest = hashlib.sha256(b'quartz cobalt marker\n').hexdigest()
        lines = ['fixture-v1\tkey\tlength\tbody-sha256\trevision-id']
        for index in range(1000):
            key = f'probe/record/{index:04}'
            lines.append(f'record\t{key}\t21\t{digest}\t{key}/a/{digest}')
        token = '1000:' + 'b' * 64
        lines.append('snapshot\t' + token)
        raw = ('\n'.join(lines) + '\n').encode()
        command = [sys.executable, str(script), 'setup']
        result = subprocess.run(command, input=raw, capture_output=True, check=True)
        parsed = json.loads(result.stdout)
        self.assertEqual(parsed['snapshot'], token)
        self.assertEqual(parsed['stdout_sha256'], hashlib.sha256(raw).hexdigest())
        bad = subprocess.run(command, input=raw.replace(b'probe/record/0000', b'probe/record/9999', 1), capture_output=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertEqual(bad.stdout, b'')

    def test_all_declared_cell_shapes(self):
        script = Path(__file__).with_name('check_synthetic_receipt.py')
        token = '1000:' + 'b' * 64
        for phrases, limit in ((1, 10), (8, 10), (1, 1000), (8, 1000), (8, 0)):
            depth = max(200, limit)
            receipt = (f'receipt-v1\nsnapshot\t{token}\nphrases\t{phrases}\nphrase-bytes\tquartz\n'
                       f'prefix\tprobe/\nrank\tbm25\nlive-only\tfalse\nlimit\t{limit}\n'
                       f'candidate-depth\t{depth}\nphrase-count-each\t{depth}\nphrase-total-each\t1000\n'
                       f'fused-count\t{limit}\nfused-total\t{depth}\nordered-result-sha256\t' + 'a' * 64 + '\n').encode()
            command = [sys.executable, str(script), 'cell', '--snapshot', token,
                       '--phrases', str(phrases), '--limit', str(limit)]
            with self.subTest(phrases=phrases, limit=limit):
                result = subprocess.run(command, input=receipt, capture_output=True, check=True)
                self.assertEqual(json.loads(result.stdout)['stdout_sha256'], hashlib.sha256(receipt).hexdigest())
                changed = receipt.replace(f'candidate-depth\t{depth}'.encode(), b'candidate-depth\t1')
                result = subprocess.run(command, input=changed, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b'')

    def test_cell_success_and_bounded_failures(self):
        script = Path(__file__).with_name('check_synthetic_receipt.py')
        token = '1000:' + 'b' * 64
        command = [sys.executable, str(script), 'cell', '--snapshot', token,
                   '--phrases', '8', '--limit', '0']
        receipt = (f'receipt-v1\nsnapshot\t{token}\nphrases\t8\nphrase-bytes\tquartz\n'
                   'prefix\tprobe/\nrank\tbm25\nlive-only\tfalse\nlimit\t0\n'
                   'candidate-depth\t200\nphrase-count-each\t200\nphrase-total-each\t1000\n'
                   'fused-count\t0\nfused-total\t200\nordered-result-sha256\t' + 'a' * 64 + '\n').encode()
        result = subprocess.run(command, input=receipt, capture_output=True, check=True)
        self.assertTrue(json.loads(result.stdout)['diagnostic_only'])
        for invalid in (receipt[:-1], b'\xff', b'x' * (1024 * 1024 + 1)):
            result = subprocess.run(command, input=invalid, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b'')


if __name__ == '__main__':
    unittest.main()
