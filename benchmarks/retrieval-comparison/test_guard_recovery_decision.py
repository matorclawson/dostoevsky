#!/usr/bin/env python3
"""Checks the fail-closed recovery decision, not actual host observations."""
import unittest

from guard_recovery_decision import REQUIRED_OBSERVATIONS, decide_recovery


class RecoveryDecisionTests(unittest.TestCase):
    def test_all_confirmed_is_failure_not_success(self):
        self.assertEqual(decide_recovery(dict.fromkeys(REQUIRED_OBSERVATIONS, True)), 'failed')

    def test_each_missing_or_unconfirmed_observation_is_unknown(self):
        for name in REQUIRED_OBSERVATIONS:
            with self.subTest(name=name):
                values = dict.fromkeys(REQUIRED_OBSERVATIONS, True)
                del values[name]
                self.assertEqual(decide_recovery(values), 'unknown')
                for invalid in (False, None, 1, 'true'):
                    values[name] = invalid
                    self.assertEqual(decide_recovery(values), 'unknown')

    def test_extra_or_malformed_observations_are_unknown(self):
        values = dict.fromkeys(REQUIRED_OBSERVATIONS, True)
        values['passed'] = True
        for invalid in (values, None, [], 'passed'):
            self.assertEqual(decide_recovery(invalid), 'unknown')


if __name__ == '__main__':
    unittest.main()
