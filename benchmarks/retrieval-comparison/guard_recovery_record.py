#!/usr/bin/env python3
"""Experimental exclusive recovery record creation; not a controller."""
import json
import fcntl
import os
from pathlib import Path
import re
import stat
import subprocess
from contextlib import contextmanager
from guard_recovery_decision import decide_recovery


def parse_memory_peak(raw):
    """Parse one positive cgroup-v2 memory.peak reading in bytes.

    Parsing alone does not bind the reading to a fresh cgroup, invocation,
    complete cell lifetime, host, or resource limits and cannot admit a run.
    """
    if not isinstance(raw, bytes) or not re.fullmatch(rb'[1-9][0-9]{0,19}\n', raw):
        raise ValueError('invalid memory peak reading')
    value = int(raw[:-1])
    if value > (1 << 64) - 1:
        raise ValueError('memory peak reading overflow')
    return value


def observe_memory_peak(cgroup, root='/sys/fs/cgroup'):
    """Read a bounded peak snapshot; it does not prove freshness or identity."""
    if (not isinstance(cgroup, str) or not cgroup.startswith('/')
            or any(part in ('', '.', '..') for part in cgroup[1:].split('/'))):
        raise ValueError('invalid cgroup path')
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for part in cgroup[1:].split('/'):
            next_fd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            os.close(fd)
            fd = next_fd
        peak_fd = os.open('memory.peak', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
        try:
            if not stat.S_ISREG(os.fstat(peak_fd).st_mode):
                raise ValueError('memory peak is not a regular file')
            with os.fdopen(peak_fd, 'rb', closefd=False) as stream:
                return parse_memory_peak(stream.read(22))
        finally:
            os.close(peak_fd)
    finally:
        os.close(fd)


def observe_cgroup_populated(cgroup, root='/sys/fs/cgroup'):
    """Observe cgroup v2 population; missing or ambiguous evidence raises.

    This snapshot does not bind a cgroup to an invocation or authorize reuse.
    The root and cgroup hierarchy must be trusted against workload mutation.
    """
    if (not isinstance(cgroup, str) or not cgroup.startswith('/')
            or any(part in ('', '.', '..') for part in cgroup[1:].split('/'))):
        raise ValueError('invalid cgroup path')
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for part in cgroup[1:].split('/'):
            next_fd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            os.close(fd)
            fd = next_fd
        events = os.open('cgroup.events', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
        try:
            if not stat.S_ISREG(os.fstat(events).st_mode):
                raise ValueError('cgroup events is not a regular file')
            with os.fdopen(events, 'r', encoding='ascii', closefd=False) as stream:
                lines = stream.read(4097)
        finally:
            os.close(events)
        if len(lines) > 4096:
            raise ValueError('oversized cgroup events')
        values = {}
        for line in lines.splitlines():
            parts = line.split()
            if len(parts) != 2 or parts[0] in values:
                raise ValueError('malformed cgroup events')
            values[parts[0]] = parts[1]
        if values.get('populated') not in ('0', '1'):
            raise ValueError('missing cgroup population')
        return values['populated'] == '1'
    finally:
        os.close(fd)


def observe_unit(unit):
    """Read one live systemd unit identity; never authorize cleanup or reuse.

    The caller must run on a trusted Linux host outside workload control. A
    successful snapshot is neither authentication nor a stable identity across
    a later stop: a controller must recheck immediately before acting.
    """
    if not isinstance(unit, str) or not re.fullmatch(
            r'[a-z0-9][a-z0-9-]{0,90}\.(service|scope)', unit):
        raise ValueError('invalid unit name')
    boot_path = Path('/proc/sys/kernel/random/boot_id')
    boot_before = boot_path.read_text(encoding='ascii').strip()
    result = subprocess.run(
        ['systemctl', '--user', 'show', unit, '--property=Id',
         '--property=InvocationID', '--property=ControlGroup', '--property=LoadState'],
        check=True, capture_output=True, text=True, timeout=10)
    boot_after = boot_path.read_text(encoding='ascii').strip()
    fields = {}
    for line in result.stdout.splitlines():
        key, separator, value = line.partition('=')
        if not separator or key in fields:
            raise ValueError('malformed systemd observation')
        fields[key] = value
    if (not re.fullmatch(r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}', boot_before)
            or boot_before != boot_after
            or set(fields) != {'Id', 'InvocationID', 'ControlGroup', 'LoadState'}
            or fields['Id'] != unit or fields['LoadState'] != 'loaded'
            or not re.fullmatch(r'[0-9a-f]{32}', fields['InvocationID'])
            or fields['InvocationID'] == '0' * 32
            or not fields['ControlGroup'].startswith('/')
            or any(part in ('', '.', '..') for part in fields['ControlGroup'][1:].split('/'))):
        raise ValueError('incomplete or ambiguous unit observation')
    return {'boot_id': boot_before, 'unit': unit,
            'invocation_id': fields['InvocationID'], 'cgroup': fields['ControlGroup']}


def recheck_unit(expected):
    """Reject a changed live unit identity; this snapshot does not authorize a stop.

    The expected identity must come from a separately trusted launch binding.
    A unit may change after this check, so callers must not treat it as atomic
    with any later systemd operation.
    """
    if not isinstance(expected, dict) or set(expected) != {
            'boot_id', 'unit', 'invocation_id', 'cgroup'}:
        raise ValueError('invalid expected unit identity')
    actual = observe_unit(expected['unit'])
    if actual != expected:
        raise ValueError('unit identity changed')
    return actual


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError('duplicate record field')
        result[key] = value
    return result


def create_record(root, job_id, host_id, input_sha256):
    """Create a new unknown record; any error prevents the caller launching work.

    Requires a trusted pre-existing root on a filesystem supporting directory
    fsync. A partial directory after failure must be treated as unknown.
    """
    if not isinstance(job_id, str) or not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,79}', job_id):
        raise ValueError('invalid job identity')
    if not isinstance(host_id, str) or not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}', host_id):
        raise ValueError('invalid host identity')
    if not isinstance(input_sha256, str) or not re.fullmatch(r'[0-9a-f]{64}', input_sha256):
        raise ValueError('invalid input digest')
    root = Path(root)
    root_fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.mkdir(job_id, 0o700, dir_fd=root_fd)
        os.fsync(root_fd)
        job_fd = os.open(job_id, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=root_fd)
        try:
            lock_fd = os.open('recovery.lock', os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                              0o600, dir_fd=job_fd)
            try:
                os.fsync(lock_fd)
            finally:
                os.close(lock_fd)
            # Unit names are deterministic, never taken from a recovery caller.
            # They identify the intended units, not their actual invocation.
            record = {'version': 1, 'job_id': job_id, 'host_id': host_id,
                      'input_sha256': input_sha256,
                      'service': job_id + '-supervisor.service',
                      'scope': job_id + '.scope', 'decision': 'unknown'}
            data = (json.dumps(record, sort_keys=True, separators=(',', ':')) + '\n').encode()
            fd = os.open('record.json', os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                         0o600, dir_fd=job_fd)
            with os.fdopen(fd, 'wb') as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
            os.fsync(job_fd)
        finally:
            os.close(job_fd)
    finally:
        os.close(root_fd)
    return root / job_id


@contextmanager
def recovery_lock(job_dir):
    """Acquire the existing job lock without waiting; trusted directory only."""
    job_fd = os.open(job_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fd = os.open('recovery.lock', os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=job_fd)
        try:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError('recovery lock is not a regular file')
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield
        finally:
            os.close(fd)
    finally:
        os.close(job_fd)


def persist_recovery_failure(job_dir, observations):
    """Persist only a conservative failure, under the recovery lock.

    Observations are not authenticated here. This is a persistence primitive,
    not a controller; callers must independently establish every observation.
    An error is non-success, including a directory fsync error after rename.
    """
    if decide_recovery(observations) != 'failed':
        raise ValueError('recovery observations do not establish failure')
    with recovery_lock(job_dir):
        directory = os.open(job_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fd = os.open('record.json', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
            with os.fdopen(fd, 'rb') as f:
                if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                    raise ValueError('recovery record is not a regular file')
                data = f.read(8193)
            if len(data) > 8192:
                raise ValueError('recovery record too large')
            record = json.loads(data.decode('utf-8'), object_pairs_hook=_unique_object)
            if not isinstance(record, dict) or set(record) != {
                    'version', 'job_id', 'host_id', 'input_sha256', 'service', 'scope', 'decision'}:
                raise ValueError('malformed recovery record')
            job = record['job_id']
            host = record['host_id']
            digest = record['input_sha256']
            if (type(record['version']) is not int or record['version'] != 1
                    or not isinstance(job, str) or not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,79}', job)
                    or job != Path(job_dir).name
                    or not isinstance(host, str) or not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}', host)
                    or not isinstance(digest, str) or not re.fullmatch(r'[0-9a-f]{64}', digest)
                    or record['service'] != job + '-supervisor.service'
                    or record['scope'] != job + '.scope' or record['decision'] != 'unknown'):
                raise ValueError('record is not an unknown version 1 record')
            record['decision'] = 'failed'
            data = (json.dumps(record, sort_keys=True, separators=(',', ':')) + '\n').encode()
            # A stale temporary file is never reused after a crash.
            name = 'record.' + os.urandom(16).hex() + '.pending'
            fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                         0o600, dir_fd=directory)
            with os.fdopen(fd, 'wb') as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
            os.replace(name, 'record.json', src_dir_fd=directory, dst_dir_fd=directory)
            os.fsync(directory)
        finally:
            os.close(directory)
