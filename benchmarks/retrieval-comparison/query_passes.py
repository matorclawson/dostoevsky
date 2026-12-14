"""Shared sequential warm-up and measured-pass accounting for vector clients."""
import hashlib
import time


def write_hashed_lines(path, lines):
    """Create an output and return the digest of the exact bytes written."""
    digest = hashlib.sha256()
    with path.open('xb') as out:
        for line in lines:
            data = line.encode('utf-8')
            out.write(data)
            digest.update(data)
    return digest.hexdigest()


def run_passes(queries, documents, k, warmup_passes, measured_passes, fetch, extract):
    docs = set(documents)
    def checked(q):
        ids = extract(fetch(q))
        if len(ids) != k or len(set(ids)) != k or any(d not in docs for d in ids):
            raise ValueError(f'{q}: incomplete, duplicate or unknown results')
        return ids
    for _ in range(warmup_passes):
        for q in queries:
            checked(q)
    rows, timings, results = [], [], []
    window_start_ns = time.monotonic_ns()
    for pass_index in range(measured_passes):
        for q in queries:
            start = time.monotonic_ns()
            response = fetch(q)
            elapsed = time.monotonic_ns() - start
            ids = extract(response)
            if len(ids) != k or len(set(ids)) != k or any(d not in docs for d in ids):
                raise ValueError(f'{q}: incomplete, duplicate or unknown results')
            if pass_index == 0:
                rows.extend(f'{q}\t{d}\t{i}\n' for i, d in enumerate(ids, 1))
            timings.append({'pass': pass_index, 'id': q, 'elapsed_ns': elapsed})
            results.append({'pass': pass_index, 'id': q, 'ids': ids})
    window_end_ns = time.monotonic_ns()
    return rows, timings, results, window_start_ns, window_end_ns
