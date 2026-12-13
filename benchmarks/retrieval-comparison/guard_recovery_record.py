#!/usr/bin/env python3
"""Experimental exclusive recovery record creation; not a controller."""
import json
import fcntl
import os
from pathlib import Path
import re
from contextlib import contextmanager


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
        fd = os.open('recovery.lock', os.O_RDWR | os.O_NOFOLLOW, dir_fd=job_fd)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield
        finally:
            os.close(fd)
    finally:
        os.close(job_fd)
