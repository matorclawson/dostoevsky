import runpy
from pathlib import Path
import unittest
from unittest import mock


class ObserverProbeTests(unittest.TestCase):
    def test_observation_failure_before_launch_does_not_stop_unit(self):
        script = Path(__file__).with_name('guard_observer_live_probe.py')
        with mock.patch('guard_recovery_record.observe_unit', side_effect=RuntimeError('observation failed')), \
             mock.patch('subprocess.run') as run:
            with self.assertRaisesRegex(RuntimeError, 'observation failed'):
                runpy.run_path(str(script), run_name='__main__')
            run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
