#!/usr/bin/env python3
"""Generate normalized MiniLM ONNX vectors from canonical corpus and query files."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import time

import numpy as np
import onnxruntime as ort
import tokenizers
from tokenizers import Tokenizer
from validate_inputs import identifier

MODEL_SHA = '6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452'
TOKENIZER_SHA = 'be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037'


def write_vector(out, digest, key, vector):
    row = (json.dumps({'id': key, 'vector': vector}, allow_nan=False) + '\n').encode('utf-8')
    out.write(row)
    digest.update(row)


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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('corpus', 'documents', 'queries', 'model-dir', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--batch-size', type=int, default=32)
    a = p.parse_args()
    try:
        if a.batch_size < 1:
            raise ValueError('batch size must be positive')
        model, tokenizer_path = a.model_dir / 'onnx/model.onnx', a.model_dir / 'tokenizer.json'
        model_bytes, tokenizer_bytes = model.read_bytes(), tokenizer_path.read_bytes()
        if hashlib.sha256(model_bytes).hexdigest() != MODEL_SHA or hashlib.sha256(tokenizer_bytes).hexdigest() != TOKENIZER_SHA:
            raise ValueError('model or tokenizer hash mismatch')
        sources = {name: path.read_bytes() for name, path in [('corpus', a.corpus), ('documents', a.documents), ('queries', a.queries)]}
        docs, queries = read_inputs(sources['corpus'], sources['documents'], sources['queries'])
        a.out.mkdir()
        started = time.monotonic_ns()
        tok = Tokenizer.from_str(tokenizer_bytes.decode('utf-8'))
        tok.enable_truncation(max_length=256)
        tok.enable_padding(pad_id=0, pad_token='[PAD]')
        session = ort.InferenceSession(model_bytes, providers=['CPUExecutionProvider'])
        if [i.name for i in session.get_inputs()] != ['input_ids', 'attention_mask', 'token_type_ids']:
            raise ValueError('unexpected ONNX inputs')
        result = {'model_sha256': MODEL_SHA, 'tokenizer_sha256': TOKENIZER_SHA,
                  'source_sha256': {name: hashlib.sha256(raw).hexdigest() for name, raw in sources.items()},
                  'python': sys.version, 'onnxruntime': ort.__version__, 'tokenizers': tokenizers.__version__, 'numpy': np.__version__,
                  'batch_size': a.batch_size, 'provider': session.get_providers(), 'max_tokens': 256,
                  'document_text': 'title + newline + text', 'pooling': 'attention-masked mean then L2 normalize', 'counts': {}}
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
                    hidden = session.run(None, inputs)[0]
                    vectors = pool_hidden(hidden, inputs['attention_mask'], len(batch))
                    for (key, _), vec in zip(batch, vectors):
                        write_vector(out, digest, key, vec.tolist())
            result['counts'][label] = {'rows': len(data), 'truncated': truncated, 'sha256': digest.hexdigest()}
        result['elapsed_ns'] = time.monotonic_ns() - started
        with (a.out / 'receipt.json').open('x', encoding='utf-8') as out:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')
    except Exception as error:
        p.exit(1, f'MiniLM generation failed (output may be incomplete): {error}\n')


if __name__ == '__main__':
    main()
