#!/usr/bin/env python3
"""Prepare one bounded, immutable Linux memfd for a reference input.

This protects bytes, not a pathname, the consuming process, or job resources.
The caller must keep the descriptor alive and establish those boundaries.
"""
import contextlib
import fcntl
import hashlib
import os
import re
import stat


@contextlib.contextmanager
def sealed_input(path, expected_sha256, max_bytes):
    if not re.fullmatch(r'[0-9a-f]{64}', expected_sha256) or not isinstance(max_bytes, int) or isinstance(max_bytes, bool) or max_bytes <= 0:
        raise ValueError('invalid digest or size limit')
    if not all(hasattr(os, n) for n in ('memfd_create', 'MFD_ALLOW_SEALING', 'MFD_CLOEXEC', 'O_NOFOLLOW')) or not all(hasattr(fcntl, n) for n in ('F_ADD_SEALS', 'F_GET_SEALS', 'F_SEAL_SEAL', 'F_SEAL_SHRINK', 'F_SEAL_GROW', 'F_SEAL_WRITE')):
        raise RuntimeError('Linux memfd sealing is required')
    source = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    fd = None
    try:
        info = os.fstat(source)
        if not stat.S_ISREG(info.st_mode) or info.st_size > max_bytes:
            raise ValueError('input is not a bounded regular file')
        fd = os.memfd_create('reference-input', os.MFD_ALLOW_SEALING | os.MFD_CLOEXEC)
        size = 0
        while True:
            chunk = os.read(source, min(1024 * 1024, max_bytes - size + 1))
            if not chunk:
                break
            size += len(chunk)
            if size > max_bytes:
                raise ValueError('input exceeds size limit')
            view = memoryview(chunk)
            while view:
                written = os.write(fd, view)
                if written <= 0:
                    raise OSError('short memfd write')
                view = view[written:]
        seals = fcntl.F_SEAL_SEAL | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_WRITE
        fcntl.fcntl(fd, fcntl.F_ADD_SEALS, seals)
        if fcntl.fcntl(fd, fcntl.F_GET_SEALS) & seals != seals:
            raise RuntimeError('memfd seals incomplete')
        os.lseek(fd, 0, os.SEEK_SET)
        digest = hashlib.sha256()
        while chunk := os.read(fd, 1024 * 1024):
            digest.update(chunk)
        if digest.hexdigest() != expected_sha256:
            raise ValueError('sealed input hash differs')
        os.lseek(fd, 0, os.SEEK_SET)
        yield fd
    finally:
        os.close(source)
        if fd is not None:
            os.close(fd)
