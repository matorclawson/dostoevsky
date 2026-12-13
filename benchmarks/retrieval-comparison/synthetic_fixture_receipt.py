"""Validate the proposed synthetic fixture driver's setup output, not its origin."""
import hashlib
import re


def valid_snapshot(token):
    match = re.fullmatch(r'(0|[1-9][0-9]{0,19}):[0-9a-f]{64}', token)
    return bool(match and int(match.group(1)) <= (1 << 64) - 1)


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
    if len(parts) != 2 or parts[0] != 'snapshot' or not valid_snapshot(parts[1]):
        raise ValueError('missing or malformed snapshot')
    return {'snapshot': parts[1], 'stdout_sha256': hashlib.sha256(text.encode('utf-8')).hexdigest()}


def validate_cell(text, snapshot, phrases, limit):
    """Validate a declared cell's receipt; do not infer origin or enforcement."""
    if (not isinstance(text, str) or not isinstance(snapshot, str) or not valid_snapshot(snapshot)
            or type(phrases) is not int or type(limit) is not int
            or (phrases, limit) not in {(1, 10), (8, 10), (1, 1000), (8, 1000), (8, 0)}):
        raise ValueError('invalid cell request')
    lines = text.splitlines()
    if not lines or lines[0] != 'receipt-v1':
        raise ValueError('invalid receipt header')
    fields = {}
    for line in lines[1:]:
        key, separator, value = line.partition('\t')
        if not separator or key in fields:
            raise ValueError('malformed or duplicate field')
        fields[key] = value
    depth = max(200, limit)
    expected = {'snapshot': snapshot, 'phrases': str(phrases), 'phrase-bytes': 'quartz',
                'prefix': 'probe/', 'rank': 'bm25', 'live-only': 'false',
                'limit': str(limit), 'candidate-depth': str(depth),
                'phrase-count-each': str(depth), 'phrase-total-each': '1000',
                'fused-count': str(limit), 'fused-total': str(depth)}
    digest = fields.pop('ordered-result-sha256', '')
    if fields != expected or not re.fullmatch(r'[0-9a-f]{64}', digest):
        raise ValueError('cell receipt mismatch')
    return {'ordered_result_sha256': digest,
            'stdout_sha256': hashlib.sha256(text.encode('utf-8')).hexdigest()}
