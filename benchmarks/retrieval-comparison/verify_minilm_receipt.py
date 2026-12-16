#!/usr/bin/env python3
"""Check a synthetic generator receipt against supplied input and output bytes.

This consistency check does not authenticate the receipt or runtime.
"""
import argparse
import hashlib
import json
import math
import os
import stat
from pathlib import Path

MODEL_SHA = '6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452'
TOKENIZER_SHA = 'be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037'


def read_bounded(path, max_bytes=16 * 1024 * 1024):
    """Read bounded regular bytes without following a final-component symlink."""
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > max_bytes:
            raise ValueError(f'input is not a bounded regular file: {path}')
        raw = source.read(max_bytes + 1)
        if len(raw) > max_bytes:
            raise ValueError(f'input exceeds size limit: {path}')
        return raw


def strict_json(raw):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f'duplicate JSON key: {key}')
            result[key] = value
        return result

    def reject_constant(value):
        raise ValueError(f'non-finite JSON constant: {value}')

    return json.loads(raw, object_pairs_hook=unique, parse_constant=reject_constant)


def verify(receipt, corpus, documents, queries, output):
    receipt_bytes = read_bounded(receipt)
    data = strict_json(receipt_bytes)
    if (data.get('model_sha256') != MODEL_SHA or
            data.get('tokenizer_sha256') != TOKENIZER_SHA):
        raise ValueError('receipt model or tokenizer identity differs')
    if (type(data.get('max_tokens')) is not int or data['max_tokens'] != 256 or
            data.get('document_text') != 'title + newline + text' or
            data.get('pooling') != 'attention-masked mean then L2 normalize'):
        raise ValueError('receipt generator settings differ')
    sources = {name: read_bounded(path) for name, path in
               [('corpus', corpus), ('documents', documents), ('queries', queries)]}
    for name, raw in sources.items():
        if data['source_sha256'][name] != hashlib.sha256(raw).hexdigest():
            raise ValueError(f'{name} hash differs')
    document_ids = sources['documents'].decode('utf-8').splitlines()
    query_lines = sources['queries'].decode('utf-8').splitlines()
    query_ids = []
    for line in query_lines:
        qid, sep, query = line.partition('\t')
        if not sep or not query.strip():
            raise ValueError('invalid query')
        query_ids.append(qid)
    for ids in (document_ids, query_ids):
        if not ids or len(set(ids)) != len(ids) or any(
                not value or any(c.isspace() for c in value) for value in ids):
            raise ValueError('invalid or duplicate source IDs')
    corpus_rows = [strict_json(line) for line in sources['corpus'].decode('utf-8').splitlines()]
    if (any(not isinstance(row, dict) or any(not isinstance(row.get(key), str)
            for key in ('id', 'title', 'text')) for row in corpus_rows) or
            [row['id'] for row in corpus_rows] != document_ids):
        raise ValueError('corpus rows or document IDs differ')
    expected_ids = {'document': document_ids, 'query': query_ids}
    for label in ('document', 'query'):
        path = output / f'{label}-vectors.jsonl'
        raw = read_bounded(path)
        if data['counts'][label]['sha256'] != hashlib.sha256(raw).hexdigest():
            raise ValueError(f'{label} vectors hash differs')
        rows = [strict_json(line) for line in raw.splitlines()]
        declared_rows = data['counts'][label]['rows']
        if type(declared_rows) is not int or len(rows) != declared_rows:
            raise ValueError(f'{label} row count differs or is not an integer')
        if any(not isinstance(row, dict) for row in rows) or [
                row.get('id') for row in rows] != expected_ids[label]:
            raise ValueError(f'{label} vector IDs or order differ')
        for row in rows:
            vector = row.get('vector')
            if (not isinstance(vector, list) or len(vector) != 384 or
                    any(isinstance(x, bool) or not isinstance(x, (int, float)) or
                        not math.isfinite(x) for x in vector)):
                raise ValueError(f'{label} invalid vector')
            if not math.isclose(math.fsum(x * x for x in vector), 1.0,
                                rel_tol=1e-4, abs_tol=1e-4):
                raise ValueError(f'{label} vector is not normalized')
    trace_bytes = read_bounded(output / 'input-trace.json')
    if data['input_trace_sha256'] != hashlib.sha256(trace_bytes).hexdigest():
        raise ValueError('input trace hash differs')
    trace = strict_json(trace_bytes)
    batch_size = data['batch_size']
    if (not isinstance(batch_size, int) or isinstance(batch_size, bool) or batch_size < 1 or
            not isinstance(trace, dict) or type(trace.get('batch_size')) is not int or
            trace['batch_size'] != batch_size):
        raise ValueError('trace and receipt batch size differ or are invalid')
    expected_batches = [(label, ids[start:start + batch_size])
                        for label, ids in expected_ids.items()
                        for start in range(0, len(ids), batch_size)]
    batches = trace.get('batches')
    if not isinstance(batches, list) or len(batches) != len(expected_batches):
        raise ValueError('input trace batch count differs')
    for recorded, (label, ids) in zip(batches, expected_batches):
        if (not isinstance(recorded, dict) or recorded.get('group') != label or
                recorded.get('ids') != ids):
            raise ValueError('input trace batch identity differs')
        names = {'input_ids', 'attention_mask', 'token_type_ids'}
        inputs, metadata = recorded.get('inputs'), recorded.get('input_metadata')
        if (not isinstance(inputs, dict) or set(inputs) != names or
                not isinstance(metadata, dict) or set(metadata) != names):
            raise ValueError('input trace feed names differ')
        shape = None
        for name in names:
            rows, detail = inputs[name], metadata[name]
            if (type(rows) is not list or len(rows) != len(ids) or
                    any(type(row) is not list or not 1 <= len(row) <= 256 for row in rows)):
                raise ValueError('input trace feed shape differs')
            width = len(rows[0])
            if any(len(row) != width or any(type(v) is not int or not -(2**63) <= v < 2**63
                                             for v in row) for row in rows):
                raise ValueError('input trace feed values or shape differ')
            if name == 'attention_mask' and any(v not in (0, 1) for row in rows for v in row):
                raise ValueError('input trace feed attention mask is not binary')
            if name == 'attention_mask' and any(not any(row) for row in rows):
                raise ValueError('input trace feed attention mask is empty')
            current_shape = [len(ids), width]
            if (shape is not None and shape != current_shape or
                    not isinstance(detail, dict) or set(detail) != {'dtype', 'shape'} or
                    detail['dtype'] != 'int64' or type(detail['shape']) is not list or
                    any(type(n) is not int for n in detail['shape']) or detail['shape'] != current_shape):
                raise ValueError('input trace feed metadata differs')
            shape = current_shape
    return {'receipt_sha256': hashlib.sha256(receipt_bytes).hexdigest(), 'status': 'consistent',
            'authentication': 'none'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('receipt', 'corpus', 'documents', 'queries', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify(args.receipt, args.corpus, args.documents, args.queries, args.output), sort_keys=True))


if __name__ == '__main__':
    main()
