import json
import subprocess
import sys
from pathlib import Path
import unittest


class ReceiptCommandTests(unittest.TestCase):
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
