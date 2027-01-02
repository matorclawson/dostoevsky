"""Compare both writers' decimal proof values with Python binary64 parsing."""
import json
import math
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

# Decimal literals include halfway values, extremes, subnormals, and signed values.
tokens = [
    '0.1', '-0.1', '1.00000000000000011102230246251565404236316680908203125',
    '1.00000000000000033306690738754696212708950042724609375',
    '9007199254740993.0', '-9007199254740993.0', '2.2250738585072014e-308',
    '2.225073858507201e-308', '4.9406564584124654e-324', '1.7976931348623157e308',
    '1.234567890123456789e-200', '-7.123456789123456789e200',
    '0.000000000000000000123456789123456789', '1.234567890123456789e+22',
]
# A fixed seed keeps any failure reproducible while sampling more exponent ranges.
rng = random.Random(20270102)
for _ in range(64):
    digits = str(rng.randrange(10**17, 10**18))
    sign = '-' if rng.randrange(2) else ''
    tokens.append(f'{sign}{digits[0]}.{digits[1:]}e{rng.randrange(-300, 301):+d}')
expected = [float(token) for token in tokens]
assert all(math.isfinite(x) and x != 0 for x in expected)
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    key = root / 'key'
    key.write_text(os.urandom(32).hex())
    key.chmod(0o600)
    proof = dict(schema='zeo.proof-packet/v1', project='demo/task', task_id='float-parity',
                 staged_at='2026-12-30T00:00:00Z', values='DECIMAL_VALUES')
    data = dict(now_ts=1800000000, lanes=[dict(slug='demo', group='G', commits=[], sessions=[])],
                proof_packets=[proof])
    source = root / 'input.json'
    source.write_text(json.dumps(data).replace('"DECIMAL_VALUES"', '[' + ','.join(tokens) + ']'))
    writers = [('native', [os.environ.get('DOST_SEAL', './dost-seal'), 'pack']),
               ('python', [sys.executable, '-IB', 'pack.py'])]
    for name, cmd in writers:
        output = root / (name + '.dost')
        subprocess.run(cmd + [source, output, '--key-file', key], check=True, capture_output=True)
        read = subprocess.run([os.environ.get('NODE', 'node'), 'conformance.mjs', output, key],
                              check=True, capture_output=True, text=True)
        values = json.loads(read.stdout)[0]['record']['values']
        assert len(values) == len(expected)
        for token, observed, wanted in zip(tokens, values, expected):
            assert observed == wanted, (name, token, observed, wanted)
        print(name, len(values), 'PASS')
