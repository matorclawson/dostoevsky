#!/usr/bin/env python3
"""Generate normalized MiniLM ONNX vectors from canonical corpus and query files."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import sys
import time

import numpy as np
import onnxruntime as ort
import tokenizers
from tokenizers import Tokenizer
from validate_inputs import identifier

MODEL_SHA = '6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452'
TOKENIZER_SHA = 'be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037'
MAX_MODEL_BYTES = 256 * 1024 * 1024
MAX_TOKENIZER_BYTES = 16 * 1024 * 1024


def read_bounded_artifact(path, limit):
    """Read a bounded regular file, rejecting a final-component symlink."""
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
            raise ValueError(f'artifact is not a bounded regular file: {path}')
        data = source.read(limit + 1)
        if len(data) > limit:
            raise ValueError(f'artifact exceeds size limit: {path}')
        return data


def write_vector(out, digest, key, vector):
    row = (json.dumps({'id': key, 'vector': vector}, allow_nan=False) + '\n').encode('utf-8')
    out.write(row)
    digest.update(row)


def recheck_output(path, expected_size, expected_digest):
    """Detect persistent changes to a bounded output before writing a receipt."""
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    digest = hashlib.sha256()
    with os.fdopen(fd, 'rb') as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != expected_size:
            raise ValueError(f'vector output size or type changed: {path}')
        remaining = expected_size + 1
        while remaining:
            chunk = source.read(min(1024 * 1024, remaining))
            if not chunk:
                break
            digest.update(chunk)
            remaining -= len(chunk)
        if remaining != 1 or digest.hexdigest() != expected_digest:
            raise ValueError(f'vector output changed: {path}')


def read_inputs(corpus, documents, queries):
    ids = documents.decode('utf-8').splitlines()
    if not ids or len(ids) != len(set(ids)) or any(not identifier(x) for x in ids):
        raise ValueError('invalid document IDs')
    rows = [json.loads(line) for line in corpus.decode('utf-8').splitlines()]
    if any(not isinstance(row, dict) or any(not isinstance(row.get(k), str) for k in ('id', 'title', 'text')) for row in rows):
        raise ValueError('invalid corpus rows')
    if [row['id'] for row in rows] != ids:
        raise ValueError('corpus IDs or order differ')
    docs = [(row['id'], row['title'] + '\n' + row['text']) for row in rows]
    qs = []
    for line in queries.decode('utf-8').splitlines():
        qid, sep, value = line.partition('\t')
        if not sep or not identifier(qid) or not value.strip():
            raise ValueError('invalid query')
        qs.append((qid, value))
    if not qs or len({qid for qid, _ in qs}) != len(qs):
        raise ValueError('empty or duplicate queries')
    return docs, qs


def validate_hidden_shape(hidden, attention_mask, batch_size):
    """Reject broadcastable but incorrect ONNX output before pooling."""
    mask_shape = attention_mask.shape
    if len(mask_shape) != 2 or mask_shape[0] != batch_size or mask_shape[1] < 1:
        raise ValueError('invalid attention mask shape')
    if hidden.shape != (batch_size, mask_shape[1], 384):
        raise ValueError('unexpected ONNX hidden-state shape')


def pool_hidden(hidden, attention_mask, batch_size):
    """Pool valid hidden states and reject invalid masks and normalization."""
    validate_hidden_shape(hidden, attention_mask, batch_size)
    if hidden.dtype != np.dtype('float32'):
        raise ValueError('unexpected ONNX hidden-state dtype')
    if not np.isfinite(hidden).all() or not np.isin(attention_mask, (0, 1)).all():
        raise ValueError('invalid hidden state or attention mask')
    mask = attention_mask[..., None].astype(np.float32)
    counts = mask.sum(axis=1)
    if np.any(counts == 0):
        raise ValueError('empty attention mask')
    with np.errstate(over='ignore', invalid='ignore', divide='ignore'):
        pooled = (hidden * mask).sum(axis=1) / counts
        norms = np.linalg.norm(pooled, axis=1, keepdims=True)
        if not np.isfinite(norms).all() or np.any(norms == 0):
            raise ValueError('invalid vector norms')
        vectors = pooled / norms
    if vectors.shape != (batch_size, 384) or not np.isfinite(vectors).all():
        raise ValueError('invalid vectors')
    return vectors


def validate_feed(model_inputs, feeds):
    """Check observed arrays against session-declared input types and dimensions."""
    names = ('input_ids', 'attention_mask', 'token_type_ids')
    if ([item.name for item in model_inputs] != list(names) or set(feeds) != set(names)):
        raise ValueError('unexpected ONNX inputs')
    symbols = {}
    feed_shape = None
    for item in model_inputs:
        if item.type != 'tensor(int64)' or not isinstance(item.shape, (list, tuple)) or len(item.shape) != 2:
            raise ValueError('invalid ONNX input contract')
        value = feeds[item.name]
        if value.dtype != np.dtype('int64') or len(value.shape) != 2:
            raise ValueError('invalid ONNX feed dtype or rank')
        if feed_shape is None:
            feed_shape = value.shape
        elif value.shape != feed_shape:
            raise ValueError('ONNX feed shapes differ')
        for declared, actual in zip(item.shape, value.shape):
            if type(actual) is not int or actual < 1:
                raise ValueError('invalid ONNX feed dimension')
            if type(declared) is int:
                if declared < 1 or declared != actual:
                    raise ValueError('ONNX static dimension mismatch')
            elif declared is not None and (type(declared) is not str or not declared):
                raise ValueError('invalid ONNX declared dimension')
            elif isinstance(declared, str):
                if declared in symbols and symbols[declared] != actual:
                    raise ValueError('ONNX symbolic dimension mismatch')
                symbols[declared] = actual


def validate_output_contract(outputs):
    """Require the pinned graph's single float hidden-state output."""
    if len(outputs) != 1:
        raise ValueError('unexpected ONNX output count')
    output = outputs[0]
    if (output.name != 'last_hidden_state' or output.type != 'tensor(float)' or
            not isinstance(output.shape, (list, tuple)) or len(output.shape) != 3 or
            list(output.shape[:2]) != ['batch_size', 'sequence_length'] or
            type(output.shape[2]) is not int or output.shape[2] != 384):
        raise ValueError('unexpected ONNX output contract')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('corpus', 'documents', 'queries', 'model-dir', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--batch-size', type=int, default=32)
    p.add_argument('--trace-inputs', action='store_true', help='record ONNX inputs for a small reference fixture')
    a = p.parse_args()
    try:
        if a.batch_size < 1:
            raise ValueError('batch size must be positive')
        model, tokenizer_path = a.model_dir / 'onnx/model.onnx', a.model_dir / 'tokenizer.json'
        model_bytes = read_bounded_artifact(model, MAX_MODEL_BYTES)
        tokenizer_bytes = read_bounded_artifact(tokenizer_path, MAX_TOKENIZER_BYTES)
        if hashlib.sha256(model_bytes).hexdigest() != MODEL_SHA or hashlib.sha256(tokenizer_bytes).hexdigest() != TOKENIZER_SHA:
            raise ValueError('model or tokenizer hash mismatch')
        sources = {name: path.read_bytes() for name, path in [('corpus', a.corpus), ('documents', a.documents), ('queries', a.queries)]}
        docs, queries = read_inputs(sources['corpus'], sources['documents'], sources['queries'])
        if a.trace_inputs and len(docs) + len(queries) > 100:
            raise ValueError('input tracing is limited to 100 fixture rows')
        a.out.mkdir()
        started = time.monotonic_ns()
        tok = Tokenizer.from_str(tokenizer_bytes.decode('utf-8'))
        tok.enable_truncation(max_length=256)
        tok.enable_padding(pad_id=0, pad_token='[PAD]')
        session = ort.InferenceSession(model_bytes, providers=['CPUExecutionProvider'])
        model_inputs = session.get_inputs()
        validate_output_contract(session.get_outputs())
        if ([i.name for i in model_inputs] != ['input_ids', 'attention_mask', 'token_type_ids'] or
                any(i.type != 'tensor(int64)' or len(i.shape) != 2 for i in model_inputs)):
            raise ValueError('unexpected ONNX inputs')
        result = {'model_sha256': MODEL_SHA, 'tokenizer_sha256': TOKENIZER_SHA,
                  'source_sha256': {name: hashlib.sha256(raw).hexdigest() for name, raw in sources.items()},
                  'python': sys.version, 'onnxruntime': ort.__version__, 'tokenizers': tokenizers.__version__, 'numpy': np.__version__,
                  'batch_size': a.batch_size, 'provider': session.get_providers(), 'max_tokens': 256,
                  'document_text': 'title + newline + text', 'pooling': 'attention-masked mean then L2 normalize', 'counts': {}}
        outputs = []
        input_trace = []
        for label, data in [('document', docs), ('query', queries)]:
            path = a.out / (label + '-vectors.jsonl')
            truncated = 0
            digest = hashlib.sha256()
            with path.open('xb') as out:
                for start in range(0, len(data), a.batch_size):
                    batch = data[start:start + a.batch_size]
                    encoded = tok.encode_batch([text for _, text in batch])
                    truncated += sum(bool(item.overflowing) for item in encoded)
                    inputs = {'input_ids': np.asarray([e.ids for e in encoded], dtype=np.int64),
                              'attention_mask': np.asarray([e.attention_mask for e in encoded], dtype=np.int64),
                              'token_type_ids': np.asarray([e.type_ids for e in encoded], dtype=np.int64)}
                    validate_feed(model_inputs, inputs)
                    if a.trace_inputs:
                        input_trace.append({'group': label, 'ids': [key for key, _ in batch],
                                            'inputs': {name: value.tolist() for name, value in inputs.items()},
                                            'input_metadata': {name: {'dtype': str(value.dtype), 'shape': list(value.shape)}
                                                               for name, value in inputs.items()}})
                    hidden = session.run(['last_hidden_state'], inputs)[0]
                    vectors = pool_hidden(hidden, inputs['attention_mask'], len(batch))
                    for (key, _), vec in zip(batch, vectors):
                        write_vector(out, digest, key, vec.tolist())
                output_size = out.tell()
            result['counts'][label] = {'rows': len(data), 'truncated': truncated, 'sha256': digest.hexdigest()}
            outputs.append((path, output_size, digest.hexdigest()))
        for output in outputs:
            recheck_output(*output)
        if a.trace_inputs:
            trace_bytes = (json.dumps({'batch_size': a.batch_size, 'batches': input_trace},
                                      separators=(',', ':'), allow_nan=False) + '\n').encode('utf-8')
            trace_path = a.out / 'input-trace.json'
            with trace_path.open('xb') as trace_out:
                trace_out.write(trace_bytes)
            result['input_trace_sha256'] = hashlib.sha256(trace_bytes).hexdigest()
            recheck_output(trace_path, len(trace_bytes), result['input_trace_sha256'])
        result['elapsed_ns'] = time.monotonic_ns() - started
        with (a.out / 'receipt.json').open('x', encoding='utf-8') as out:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')
    except Exception as error:
        p.exit(1, f'MiniLM generation failed (output may be incomplete): {error}\n')


if __name__ == '__main__':
    main()
