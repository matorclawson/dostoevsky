#!/usr/bin/env python3
"""Record one CLI BM25 search per query. This is not a persistent-client benchmark."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'retrieval'))
from make_run import terms


def queries(path):
    raw = path.read_bytes()
    rows, seen = [], set()
    for number, line in enumerate(raw.decode('utf-8').splitlines(), 1):
        qid, sep, query = line.partition('\t')
        if not sep or not qid or not query or qid in seen or any(c.isspace() for c in qid):
            raise ValueError(f'invalid or duplicate query at line {number}')
        seen.add(qid)
        rows.append((qid, query))
    if not rows:
        raise ValueError('empty query file')
    return raw, rows


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--bin', required=True)
    p.add_argument('--store', required=True)
    p.add_argument('--queries', required=True, type=Path)
    p.add_argument('--out', required=True, type=Path, help='new JSONL receipt; never overwrite')
    p.add_argument('--limit', type=int, default=100)
    p.add_argument('--timeout', type=float, default=600)
    a = p.parse_args()
    if not 1 <= a.limit <= 10000 or a.timeout <= 0:
        p.error('invalid limit or timeout')
    raw, rows = queries(a.queries)
    failures = 0
    with a.out.open('x', encoding='utf-8') as out:
        def emit(obj):
            out.write(json.dumps(obj, ensure_ascii=False, allow_nan=False) + '\n')
            out.flush()
        emit({'type': 'manifest', 'query_sha256': hashlib.sha256(raw).hexdigest(),
              'query_count': len(rows), 'limit': a.limit, 'timeout_seconds': a.timeout,
              'boundary': 'one CLI process per query, including process startup',
              'bin': a.bin, 'store': a.store})
        for qid, query in rows:
            ts = terms(query)
            record = {'type': 'query', 'id': qid, 'terms': ts, 'status': 'error'}
            start = time.monotonic_ns()
            try:
                if not ts:
                    raise ValueError('query has no valid terms')
                result = subprocess.run([a.bin, 'mem', 'search', *ts, '--rank', 'bm25',
                    '--limit', str(a.limit), '--store', a.store, '--format', 'json'],
                    capture_output=True, text=True, timeout=a.timeout, check=False)
                record['exit_code'] = result.returncode
                record['stderr'] = result.stderr
                if result.returncode:
                    raise ValueError('search returned nonzero')
                payload = json.loads(result.stdout)
                hits = payload['results']
                if not isinstance(hits, list) or len(hits) > a.limit:
                    raise ValueError('invalid result list')
                keys = [h['key'] for h in hits]
                if len(keys) != len(set(keys)):
                    raise ValueError('duplicate result keys')
                record.update(status='ok', results=hits, warnings=payload.get('warnings'),
                              snapshot=payload.get('snapshot'), total=payload.get('total'))
            except (ValueError, KeyError, TypeError, OSError, subprocess.TimeoutExpired) as e:
                failures += 1
                record['error'] = str(e)
            record['elapsed_ns'] = time.monotonic_ns() - start
            emit(record)
        emit({'type': 'summary', 'queries': len(rows), 'failures': failures})
    return 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
