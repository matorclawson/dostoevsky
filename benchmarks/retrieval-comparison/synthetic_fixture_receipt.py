"""Validate the proposed synthetic fixture driver's setup output, not its origin."""
import hashlib


def validate_setup(text):
    """Return the snapshot and output digest only for a complete v1 manifest.

    The caller must also verify the process exit, source and binary identity,
    resource controls, and store contents independently. A valid stdout is not
    proof that any of those conditions were met.
    """
    if not isinstance(text, str):
        raise ValueError('setup output must be text')
    lines = text.splitlines()
    if len(lines) != 1002 or lines[0] != 'fixture-v1\tkey\tlength\tbody-sha256\trevision-id':
        raise ValueError('incomplete or malformed setup output')
    body = b'quartz cobalt marker\n'
    digest = hashlib.sha256(body).hexdigest()
    for index, line in enumerate(lines[1:1001]):
        key = f'probe/record/{index:04}'
        if line.split('\t') != ['record', key, str(len(body)), digest, f'{key}/a/{digest}']:
            raise ValueError('fixture record mismatch')
    parts = lines[-1].split('\t')
    if len(parts) != 2 or parts[0] != 'snapshot' or not parts[1] or any(c.isspace() for c in parts[1]):
        raise ValueError('missing or malformed snapshot')
    return {'snapshot': parts[1], 'stdout_sha256': hashlib.sha256(text.encode('utf-8')).hexdigest()}
