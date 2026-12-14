import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent


class Child:
    pid = 456
    def __init__(self): self.polls = iter((None, 0))
    def poll(self): return next(self.polls, 0)
    def wait(self, timeout=None): return 0


class SamplerBoundary(unittest.TestCase):
    def test_final_service_must_remain_live_and_identical(self):
        for final, verified in (('100 S original', True), ('0 S original', False),
                                ('100 Z original', False), ('100 S replaced', False)):
            with self.subTest(final=final), tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as tmp:
                root = Path(tmp)
                args = ['sampler', '--service-pid', '123', '--samples', str(root / 'samples'),
                        '--receipt', str(root / 'receipt'), '--', 'client']
                observations = iter(('100 S original', '100 S original', '50 S client', final))
                def ps(*args, **kwargs):
                    return subprocess.CompletedProcess(args[0], 0, stdout=next(observations))
                with mock.patch.object(sys, 'argv', args), mock.patch.object(subprocess, 'run', side_effect=ps), \
                     mock.patch.object(subprocess, 'Popen', return_value=Child()), mock.patch('time.sleep'):
                    if verified:
                        runpy.run_path(str(HERE / 'sample_query_resources.py'), run_name='__main__')
                    else:
                        with self.assertRaisesRegex(ValueError, 'service identity changed or process is not live'):
                            runpy.run_path(str(HERE / 'sample_query_resources.py'), run_name='__main__')
                receipt = json.loads((root / 'receipt').read_text())
                self.assertEqual(receipt['status'], 'verified' if verified else 'failed')
                self.assertEqual(len((root / 'samples').read_text().splitlines()), 1)


if __name__ == '__main__': unittest.main()
