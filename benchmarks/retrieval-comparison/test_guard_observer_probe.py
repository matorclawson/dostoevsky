import runpy
import subprocess
from pathlib import Path
import unittest
from unittest import mock


class ObserverProbeTests(unittest.TestCase):
    def test_reports_object_path_reuse_after_distinct_invocation(self):
        script = Path(__file__).with_name('guard_observer_live_probe.py')
        first = {'boot_id': 'boot', 'invocation_id': 'first', 'cgroup': '/job'}
        second = {'boot_id': 'boot', 'invocation_id': 'second', 'cgroup': '/job'}

        def command(args, **kwargs):
            if args[0] == 'busctl':
                return subprocess.CompletedProcess(args, 0, 'o "/org/freedesktop/systemd1/unit/job_2eservice"\n', '')
            if args[0] == 'systemctl' and any('missing' in arg for arg in args):
                return subprocess.CompletedProcess(args, 5, '', 'not loaded')
            return subprocess.CompletedProcess(args, 0, '', '')

        launched = []
        def track_command(args, **kwargs):
            if args[0] == 'systemd-run':
                launched.append(True)
            return command(args, **kwargs)

        def recheck(expected):
            if expected is first and len(launched) == 2:
                raise ValueError('stale')
            return expected

        with mock.patch('guard_recovery_record.observe_unit', side_effect=[ValueError('missing'), first, first, second]), \
             mock.patch('guard_recovery_record.recheck_unit', side_effect=recheck), \
             mock.patch('guard_recovery_record.observe_cgroup_populated', side_effect=[True, True, False]), \
             mock.patch('subprocess.run', side_effect=track_command), \
             mock.patch('builtins.print') as output:
            runpy.run_path(str(script), run_name='__main__')
            self.assertTrue(any('unit object path reused=True' in str(call) for call in output.call_args_list))

    def test_observation_failure_before_launch_does_not_stop_unit(self):
        script = Path(__file__).with_name('guard_observer_live_probe.py')
        with mock.patch('guard_recovery_record.observe_unit', side_effect=RuntimeError('observation failed')), \
             mock.patch('subprocess.run') as run:
            with self.assertRaisesRegex(RuntimeError, 'observation failed'):
                runpy.run_path(str(script), run_name='__main__')
            run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
