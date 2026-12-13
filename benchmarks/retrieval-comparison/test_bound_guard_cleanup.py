import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


class CleanupTests(unittest.TestCase):
    def test_stop_failure_prevents_probe_success(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as directory:
            root = Path(directory)
            stage = root / 'job'
            result = root / 'result'
            stage.mkdir()
            result.mkdir()
            process = mock.Mock()
            process.wait.return_value = 1  # Expected missing supervisor failure.
            with mock.patch.dict(os.environ, ZEO_STAGE=str(stage), ZEO_RESULT=str(result)), \
                 mock.patch.object(sys, 'argv', ['linux_bound_guard_probe.py', 'supervisor-error']), \
                 mock.patch('subprocess.Popen', return_value=process), \
                 mock.patch('subprocess.run', side_effect=subprocess.CalledProcessError(1, 'stop')) as stop:
                with self.assertRaises(subprocess.CalledProcessError):
                    runpy.run_path(str(Path(__file__).with_name('linux_bound_guard_probe.py')), run_name='__main__')
                self.assertTrue(stop.call_args.kwargs['check'])
                self.assertEqual(process.wait.call_count, 2)


if __name__ == '__main__':
    unittest.main()
