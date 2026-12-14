#!/usr/bin/env python3
"""Check this process group's live dt host-lock slot; this is a point-in-time check."""
import argparse
import datetime
import json
import os
import subprocess
from pathlib import Path


def validate(status, pgid, job):
    if status.get('ok') is not True or not isinstance(status.get('data'), dict):
        raise ValueError('invalid host-lock status')
    slots = status['data'].get('slots')
    if not isinstance(slots, list) or not slots:
        raise ValueError('host-lock slots missing')
    matches = []
    for slot in slots:
        if not isinstance(slot, dict):
            raise ValueError('invalid host-lock slot')
        owner = slot.get('owner')
        if not isinstance(owner, dict):
            continue
        work = owner.get('work')
        if isinstance(work, dict) and type(work.get('pgid')) is int and work['pgid'] == pgid:
            matches.append(slot)
    if len(matches) != 1:
        raise ValueError('no unique slot for this process group')
    slot = matches[0]
    owner, work = slot['owner'], slot['owner']['work']
    if (slot.get('held') is not True or slot.get('ownerAlive') is not True
            or not isinstance(slot.get('verdict'), dict) or slot['verdict'].get('kind') != 'held'
            or owner.get('job') != job or owner.get('host') != 'ENG-UK-0006'
            or work.get('state') != 'running' or work.get('gated') is not True):
        raise ValueError('host-lock owner is not live and gated for this job')
    return {'slot': slot['slot'], 'job': job, 'host': owner['host'], 'owner_pid': owner['pid'],
            'work_pgid': pgid, 'work_pid': work['pid'], 'started_at': owner['startedAt'],
            'other_held_slots_reported': sum(s.get('held') is True for s in slots if s is not slot),
            'reported_slot_count': len(slots),
            'scope_note': 'Status may be scoped to the inherited lock slot; it does not establish host isolation.'}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--job', required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    with a.out.open('x') as out:
        result = {'status': 'failed', 'checked_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  'process_group': os.getpgrp()}
        try:
            proc = subprocess.run(['/Users/Shared/zeo/bin/dt', 'host-lock', '--status', '--json'],
                                  capture_output=True, text=True, timeout=20, check=True)
            result.update(validate(json.loads(proc.stdout), os.getpgrp(), a.job), status='verified')
        except Exception as error:
            result['error'] = f'{type(error).__name__}: {error}'
            raise
        finally:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')


if __name__ == '__main__':
    raise SystemExit('Historical ENG-UK receipt tool disabled; Linux gate-job binding is not yet implemented.')
