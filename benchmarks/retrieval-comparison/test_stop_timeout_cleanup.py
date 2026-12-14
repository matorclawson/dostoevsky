"""Check cleanup is attempted and its failure prevents a successful probe."""
from pathlib import Path
import runpy
import subprocess
import unittest
from unittest import mock


class TimeoutProbeCleanupTests(unittest.TestCase):
    def test_launch_timeout_is_not_hidden_by_successful_stop(self):
        calls = []

        def run(args, **kwargs):
            calls.append((args, kwargs))
            if args[0] == 'systemd-run':
                raise subprocess.TimeoutExpired(args, 15)
            return subprocess.CompletedProcess(args, 0, '', '')

        with mock.patch('subprocess.run', side_effect=run):
            with self.assertRaises(subprocess.TimeoutExpired):
                runpy.run_path(str(Path(__file__).with_name('guard_stop_timeout_probe.py')),
                               run_name='__main__')
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[1][0][:3], ['systemctl', '--user', 'stop'])
        self.assertTrue(calls[1][1]['check'])

    def test_launch_timeout_still_attempts_checked_stop(self):
        calls = []

        def run(args, **kwargs):
            calls.append((args, kwargs))
            if args[0] == 'systemd-run':
                raise subprocess.TimeoutExpired(args, 15)
            raise subprocess.CalledProcessError(1, args)

        with mock.patch('subprocess.run', side_effect=run):
            with self.assertRaises(subprocess.CalledProcessError):
                runpy.run_path(str(Path(__file__).with_name('guard_stop_timeout_probe.py')),
                               run_name='__main__')
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[1][0][:3], ['systemctl', '--user', 'stop'])
        self.assertTrue(calls[1][1]['check'])


if __name__ == '__main__':
    unittest.main()
