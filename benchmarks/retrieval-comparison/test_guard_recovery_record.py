import json
import os
from pathlib import Path
import select
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from guard_recovery_record import create_record, recovery_lock, persist_recovery_failure, observe_unit, observe_cgroup_populated, recheck_unit, parse_memory_peak, observe_memory_peak
from guard_recovery_decision import REQUIRED_OBSERVATIONS


class RecordTests(unittest.TestCase):
    def test_directory_replacement_does_not_redirect_locked_write(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            root = Path(base)
            job = create_record(root, 'job', 'host', 'a' * 64)
            other = root / 'other'
            other.mkdir()
            replacement = create_record(other, 'job', 'host', 'b' * 64)
            parked = root / 'parked'
            real_flock = __import__('fcntl').flock

            def replace_after_lock(fd, operation):
                real_flock(fd, operation)
                job.rename(parked)
                replacement.rename(job)

            with mock.patch('guard_recovery_record.fcntl.flock', side_effect=replace_after_lock):
                persist_recovery_failure(job, dict.fromkeys(REQUIRED_OBSERVATIONS, True))
            self.assertEqual(json.loads((parked / 'record.json').read_text())['decision'], 'failed')
            self.assertEqual(json.loads((job / 'record.json').read_text())['decision'], 'unknown')

    def test_recovery_rejects_fifo_and_oversized_record(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            job = create_record(base, 'job', 'host', 'a' * 64)
            observations = {name: True for name in REQUIRED_OBSERVATIONS}
            record = job / 'record.json'
            record.write_bytes(b' ' * 8193)
            with self.assertRaisesRegex(ValueError, 'too large'):
                persist_recovery_failure(job, observations)
            record.unlink()
            os.mkfifo(record)
            with self.assertRaisesRegex(ValueError, 'not a regular file'):
                persist_recovery_failure(job, observations)
            lock = job / 'recovery.lock'
            lock.unlink()
            os.mkfifo(lock)
            with self.assertRaisesRegex(ValueError, 'not a regular file'):
                with recovery_lock(job):
                    pass

    def test_peak_observer_rejects_missing_links_and_oversized_data(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            group = Path(base) / 'slice' / 'job'
            group.mkdir(parents=True)
            peak = group / 'memory.peak'
            with self.assertRaises(FileNotFoundError):
                observe_memory_peak('/slice/job', base)
            peak.write_bytes(b'4096\n')
            self.assertEqual(observe_memory_peak('/slice/job', base), 4096)
            peak.write_bytes(b'1' * 200 + b'\n')
            with self.assertRaises(ValueError):
                observe_memory_peak('/slice/job', base)
            peak.unlink()
            peak.symlink_to(Path(base) / 'elsewhere')
            with self.assertRaises(OSError):
                observe_memory_peak('/slice/job', base)
            for path in ('/slice/../job', '/slice//job', 'slice/job', '/'):
                with self.subTest(path=path), self.assertRaises(ValueError):
                    observe_memory_peak(path, base)

    def test_memory_peak_rejects_missing_ambiguous_and_overflow(self):
        self.assertEqual(parse_memory_peak(b'4096\n'), 4096)
        self.assertEqual(parse_memory_peak(b'18446744073709551615\n'), (1 << 64) - 1)
        for raw in (b'', b'0\n', b'01\n', b'-1\n', b'1', b'1\n2\n',
                    b'1 \n', b'18446744073709551616\n', '4096\n'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                parse_memory_peak(raw)

    def test_recheck_rejects_changed_or_unobservable_unit(self):
        expected = {'boot_id': 'boot', 'unit': 'job.service',
                    'invocation_id': 'first', 'cgroup': '/job'}
        with mock.patch('guard_recovery_record.observe_unit', return_value=dict(expected)) as observe:
            self.assertEqual(recheck_unit(expected), expected)
            observe.assert_called_once_with('job.service')
            for field in expected:
                observe.return_value = dict(expected, **{field: 'changed'})
                with self.subTest(field=field), self.assertRaises(ValueError):
                    recheck_unit(expected)
            with self.assertRaises(ValueError):
                recheck_unit({'unit': 'job.service'})
            observe.side_effect = OSError('observation failed')
            with self.assertRaises(OSError):
                recheck_unit(expected)

    def test_cgroup_population_fails_closed(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            group = Path(base) / 'slice' / 'job'
            group.mkdir(parents=True)
            events = group / 'cgroup.events'
            for value, expected in [('0', False), ('1', True)]:
                events.write_text('populated ' + value + '\nfrozen 0\n')
                self.assertEqual(observe_cgroup_populated('/slice/job', base), expected)
            for value in ('', 'populated 2\n', 'populated 0\npopulated 1\n', 'populated\n',
                          'populated 0', 'populated 0\r\n', 'populated 0\vfrozen 0\n'):
                events.write_text(value)
                with self.assertRaises(ValueError):
                    observe_cgroup_populated('/slice/job', base)
            with self.assertRaises(FileNotFoundError):
                observe_cgroup_populated('/slice/missing', base)
            with self.assertRaises(ValueError):
                observe_cgroup_populated('/slice/../job', base)
            events.unlink()
            os.mkfifo(events)
            with self.assertRaisesRegex(ValueError, 'not a regular file'):
                observe_cgroup_populated('/slice/job', base)
            events.unlink()
            events.write_bytes(b'populated 0\n' + b'x' * 4096)
            with self.assertRaisesRegex(ValueError, 'oversized'):
                observe_cgroup_populated('/slice/job', base)
            events.write_bytes(b'populated 0\n\xff')
            with self.assertRaises(UnicodeDecodeError):
                observe_cgroup_populated('/slice/job', base)
            events.unlink()
            events.symlink_to(Path(base) / 'elsewhere')
            with self.assertRaises(OSError):
                observe_cgroup_populated('/slice/job', base)
            (Path(base) / 'link').symlink_to(group, target_is_directory=True)
            with self.assertRaises(OSError):
                observe_cgroup_populated('/link', base)

    def test_unit_snapshot_rejects_ambiguous_identity(self):
        boot = '12345678-1234-1234-1234-123456789abc'
        output = ('Id=job-supervisor.service\nInvocationID=' + 'a' * 32 +
                  '\nControlGroup=/user.slice/job.service\nLoadState=loaded\n')
        with mock.patch('guard_recovery_record.Path.read_text', return_value=boot), \
             mock.patch('guard_recovery_record.subprocess.run') as run:
            run.return_value.stdout = output
            snapshot = observe_unit('job-supervisor.service')
            self.assertEqual(snapshot['invocation_id'], 'a' * 32)
            self.assertEqual(snapshot['boot_id'], boot)
            for changed in (output.replace('a' * 32, '0' * 32),
                            output.replace('job-supervisor.service', 'other.service'),
                            output.replace('loaded', 'not-found'),
                            output.replace('/user.slice/job.service', '/user.slice/../other'),
                            output + 'Id=job-supervisor.service\n'):
                run.return_value.stdout = changed
                with self.subTest(output=changed), self.assertRaises(ValueError):
                    observe_unit('job-supervisor.service')
            with self.assertRaises(ValueError):
                observe_unit('../other.service')
        with mock.patch('guard_recovery_record.Path.read_text', side_effect=[boot, 'changed']), \
             mock.patch('guard_recovery_record.subprocess.run') as run:
            run.return_value.stdout = output
            with self.assertRaises(ValueError):
                observe_unit('job-supervisor.service')

    def test_killed_before_rename_leaves_unknown_and_releases_lock(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            path = create_record(Path(base), 'job-interrupt', 'test-host', 'a' * 64)
            script = '''
import sys, time
import guard_recovery_record as record
from guard_recovery_decision import REQUIRED_OBSERVATIONS
def pause(*args, **kwargs):
    print("before-rename", flush=True)
    time.sleep(60)
record.os.replace = pause
record.persist_recovery_failure(sys.argv[1], dict.fromkeys(REQUIRED_OBSERVATIONS, True))
'''
            env = dict(os.environ, PYTHONPATH=str(Path(__file__).resolve().parent),
                       PYTHONDONTWRITEBYTECODE='1')
            child = subprocess.Popen([sys.executable, '-c', script, str(path)], env=env,
                                     stdout=subprocess.PIPE, text=True)
            try:
                self.assertTrue(select.select([child.stdout], [], [], 5)[0])
                self.assertEqual(child.stdout.readline().strip(), 'before-rename')
                child.kill()
                child.wait(timeout=5)
                self.assertEqual(json.loads((path / 'record.json').read_text())['decision'], 'unknown')
                persist_recovery_failure(path, dict.fromkeys(REQUIRED_OBSERVATIONS, True))
                self.assertEqual(json.loads((path / 'record.json').read_text())['decision'], 'failed')
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                child.stdout.close()

    def test_malformed_records_cannot_become_failed(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            path = create_record(Path(base), 'job-validation', 'test-host', 'a' * 64)
            record_path = path / 'record.json'
            original = json.loads(record_path.read_text())
            observations = dict.fromkeys(REQUIRED_OBSERVATIONS, True)
            for changes in ({'job_id': 'other'}, {'host_id': ''}, {'input_sha256': 'bad'},
                            {'service': 'other.service'}, {'scope': 'other.scope'},
                            {'version': True}, {'extra': 1}):
                record = dict(original, **changes)
                record_path.write_text(json.dumps(record))
                with self.subTest(changes=changes):
                    with self.assertRaises(ValueError):
                        persist_recovery_failure(path, observations)
                    self.assertEqual(json.loads(record_path.read_text()), record)
            encoded = json.dumps(original)
            record_path.write_text(encoded[:-1] + ', "decision": "unknown"}')
            with self.assertRaises(ValueError):
                persist_recovery_failure(path, observations)

    def test_directory_sync_failure_after_rename_is_reported(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            path = create_record(Path(base), 'job-sync', 'test-host', 'a' * 64)
            observations = dict.fromkeys(REQUIRED_OBSERVATIONS, True)
            real_fsync = os.fsync

            def fail_directory_sync(fd):
                if stat.S_ISDIR(os.fstat(fd).st_mode):
                    raise OSError('injected directory sync failure')
                return real_fsync(fd)

            with mock.patch('guard_recovery_record.os.fsync', side_effect=fail_directory_sync):
                with self.assertRaises(OSError):
                    persist_recovery_failure(path, observations)
            # Rename happened, but its crash durability is unknown to the caller.
            self.assertEqual(json.loads((path / 'record.json').read_text())['decision'], 'failed')
            with self.assertRaises(ValueError):
                persist_recovery_failure(path, observations)

    def test_failure_transition_and_interrupted_rename(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            path = create_record(Path(base), 'job-transition', 'test-host', 'a' * 64)
            observations = dict.fromkeys(REQUIRED_OBSERVATIONS, True)
            with self.assertRaises(ValueError):
                persist_recovery_failure(path, {})
            with recovery_lock(path):
                with self.assertRaises(BlockingIOError):
                    persist_recovery_failure(path, observations)
            with mock.patch('guard_recovery_record.os.replace', side_effect=OSError('injected')):
                with self.assertRaises(OSError):
                    persist_recovery_failure(path, observations)
            self.assertEqual(json.loads((path / 'record.json').read_text())['decision'], 'unknown')
            persist_recovery_failure(path, observations)
            self.assertEqual(json.loads((path / 'record.json').read_text())['decision'], 'failed')
            with self.assertRaises(ValueError):
                persist_recovery_failure(path, observations)

    def test_lock_released_when_holder_is_killed(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            path = create_record(Path(base), 'job-death', 'test-host', 'a' * 64)
            script = ("import sys, time; from guard_recovery_record import recovery_lock; "
                      "lock = recovery_lock(sys.argv[1]); lock.__enter__(); "
                      "print('locked', flush=True); time.sleep(60)")
            env = dict(os.environ, PYTHONPATH=str(Path(__file__).resolve().parent),
                       PYTHONDONTWRITEBYTECODE='1')
            child = subprocess.Popen([sys.executable, '-c', script, str(path)],
                                     env=env, stdout=subprocess.PIPE, text=True)
            try:
                self.assertTrue(select.select([child.stdout], [], [], 5)[0],
                                'lock holder did not become ready')
                self.assertEqual(child.stdout.readline().strip(), 'locked')
                with self.assertRaises(BlockingIOError):
                    with recovery_lock(path):
                        self.fail('concurrent recovery acquired lock')
                child.kill()
                child.wait(timeout=5)
                with recovery_lock(path):
                    pass
                self.assertEqual(json.loads((path / 'record.json').read_text())['decision'],
                                 'unknown')
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                child.stdout.close()

    def test_exclusive_unknown_and_validation(self):
        with tempfile.TemporaryDirectory(dir=os.environ['ZEO_TEST_TMP']) as base:
            root = Path(base)
            path = create_record(root, 'job-1', 'test-host', 'a' * 64)
            record = json.loads((path / 'record.json').read_text())
            self.assertEqual(record['decision'], 'unknown')
            self.assertEqual(record['job_id'], 'job-1')
            self.assertEqual(record['service'], 'job-1-supervisor.service')
            self.assertEqual(record['scope'], 'job-1.scope')
            with recovery_lock(path):
                with self.assertRaises(BlockingIOError):
                    with recovery_lock(path):
                        self.fail('concurrent recovery acquired lock')
                script = ('import sys; from guard_recovery_record import recovery_lock; '
                          'lock = recovery_lock(sys.argv[1]); lock.__enter__()')
                env = dict(os.environ, PYTHONPATH=str(Path(__file__).resolve().parent),
                           PYTHONDONTWRITEBYTECODE='1')
                child = subprocess.run([sys.executable, '-c', script, str(path)],
                                       env=env, capture_output=True, text=True, timeout=5)
                self.assertNotEqual(child.returncode, 0)
                self.assertIn('BlockingIOError', child.stderr)
            with recovery_lock(path):
                pass
            with self.assertRaises(FileExistsError):
                create_record(root, 'job-1', 'test-host', 'a' * 64)
            for job, host, digest in [('../bad', 'host', 'a' * 64), ('ok', '', 'a' * 64),
                                      ('ok', 'host', 'bad')]:
                with self.assertRaises(ValueError):
                    create_record(root, job, host, digest)
            self.assertEqual(json.loads((path / 'record.json').read_text()), record)


if __name__ == '__main__':
    unittest.main()
