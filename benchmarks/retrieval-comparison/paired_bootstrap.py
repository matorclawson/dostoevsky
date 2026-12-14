#!/usr/bin/env python3
"""Paired query bootstrap of relevance differences between two complete ranked runs."""
import argparse
import json
import math
from pathlib import Path
import platform
import random

from score_run import score

METRICS = ('recall@5', 'recall@10', 'recall@100', 'ndcg@10')


def percentile(values, p):
    values = sorted(values)
    position = (len(values) - 1) * p
    lower = math.floor(position)
    upper = math.ceil(position)
    return values[lower] + (values[upper] - values[lower]) * (position - lower)


def compare(documents, queries, qrels, run_a, run_b, seed, repetitions, confidence):
    if repetitions < 1 or not 0 < confidence < 1:
        raise ValueError('repetitions must be positive and confidence between zero and one')
    a = score(documents, queries, qrels, run_a)
    b = score(documents, queries, qrels, run_b)
    if a['inputs'] != b['inputs']:
        raise ValueError('canonical inputs changed between scoring runs')
    left, right = a['per_query'], b['per_query']
    if [row['id'] for row in left] != [row['id'] for row in right]:
        raise ValueError('query identities do not match')
    n = len(left)
    differences = {m: [y[m] - x[m] for x, y in zip(left, right)] for m in METRICS}
    draws = {m: [] for m in METRICS}
    rng = random.Random(seed)
    for _ in range(repetitions):
        indices = [rng.randrange(n) for _ in range(n)]
        for metric in METRICS:
            draws[metric].append(math.fsum(differences[metric][i] for i in indices) / n)
    tail = (1 - confidence) / 2
    results = {m: {'mean_difference_b_minus_a': math.fsum(differences[m]) / n,
                   'percentile_interval': [percentile(draws[m], tail), percentile(draws[m], 1 - tail)]}
               for m in METRICS}
    return {'inputs': a['inputs'], 'run_a_sha256': a['run_sha256'], 'run_b_sha256': b['run_sha256'],
            'query_count': n, 'seed': seed, 'repetitions': repetitions, 'confidence': confidence,
            'python_version': platform.python_version(), 'results': results,
            'method': 'paired query resampling with replacement; percentile interval with linear interpolation; B minus A',
            'definition': a['definition']}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('documents', 'queries', 'qrels', 'run-a', 'run-b', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--seed', type=int, required=True)
    p.add_argument('--repetitions', type=int, default=10000)
    p.add_argument('--confidence', type=float, default=0.95)
    a = p.parse_args()
    try:
        result = compare(a.documents, a.queries, a.qrels, a.run_a, a.run_b, a.seed, a.repetitions, a.confidence)
        with a.out.open('x', encoding='utf-8') as dest:
            json.dump(result, dest, indent=2, allow_nan=False)
            dest.write('\n')
    except (ValueError, OSError, UnicodeError, OverflowError) as error:
        p.exit(1, f'bootstrap failed: {error}\n')


if __name__ == '__main__':
    main()
