#!/usr/bin/env python3
"""Emit the preregistered SciFact execution order as deterministic JSON."""
import hashlib
import json
import sys

DOMAIN = 'dostoevsky-scifact-20261213-v1'
CELLS = tuple(f'{engine}-{setting}' for engine in ('chroma', 'qdrant')
              for setting in ('default', 'ef50', 'ef100', 'ef200'))


def make_schedule():
    slots = []
    for block in range(1, 6):
        def key(cell):
            digest = hashlib.sha256(f'{DOMAIN}|{block}|{cell}'.encode('utf-8')).hexdigest()
            return digest, cell
        for position, cell in enumerate(sorted(CELLS, key=key), 1):
            slots.append({'block': block, 'position': position, 'cell': cell,
                          'order_sha256': key(cell)[0]})
    return {'schema': 'scifact-schedule-v1', 'domain': DOMAIN, 'slots': slots}


def main():
    if len(sys.argv) != 1:
        raise SystemExit('usage: scifact_schedule.py > schedule.json')
    print(json.dumps(make_schedule(), indent=2, sort_keys=True))


if __name__ == '__main__':
    main()
