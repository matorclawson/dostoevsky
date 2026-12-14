#!/usr/bin/env python3
"""Compare ONNX fixture embeddings and token IDs to Sentence Transformers/PyTorch."""
import argparse
import hashlib
import json
from pathlib import Path

import numpy as np
import sentence_transformers
import torch
import transformers
from sentence_transformers import SentenceTransformer
from tokenizers import Tokenizer


def compare_tokenizer_inputs(encoded, reference):
    for name, attribute in (("input_ids", "ids"), ("attention_mask", "attention_mask"),
                            ("token_type_ids", "type_ids")):
        if name not in reference or not np.array_equal(
                np.asarray([getattr(item, attribute) for item in encoded]), reference[name]):
            raise ValueError(f"{name} differs")


def check_fixture_ids(expected, observed, kind):
    if any(not isinstance(key, str) or not key for key in expected) or len(set(expected)) != len(expected):
        raise ValueError(f'{kind} fixture IDs must be nonempty and unique')
    if expected != [row['id'] for row in observed]:
        raise ValueError(f'{kind} fixture IDs differ')


def compare_vectors(reference, observed, row_count, dimension=384):
    reference = np.asarray(reference, dtype=np.float64)
    observed = np.asarray(observed, dtype=np.float64)
    if (reference.ndim != 2 or reference.shape[0] != row_count or
            row_count == 0 or reference.shape[1] != dimension or observed.shape != reference.shape):
        raise ValueError('embedding shapes differ or are empty')
    if not np.isfinite(reference).all() or not np.isfinite(observed).all():
        raise ValueError('embeddings must be finite')
    reference_norm = np.linalg.norm(reference, axis=1)
    observed_norm = np.linalg.norm(observed, axis=1)
    if (not np.isfinite(reference_norm).all() or not np.isfinite(observed_norm).all() or
            (reference_norm == 0).any() or (observed_norm == 0).any()):
        raise ValueError('embedding norms must be finite and nonzero')
    differences = np.max(np.abs(reference - observed), axis=1)
    cosine = np.sum((reference / reference_norm[:, None]) *
                    (observed / observed_norm[:, None]), axis=1)
    if not np.isfinite(differences).all() or not np.isfinite(cosine).all() or np.max(differences) > 1e-4 or np.min(cosine) < 0.99999:
        raise ValueError('ONNX and reference embeddings differ beyond tolerance')
    return differences, cosine


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--model', type=Path, required=True)
    p.add_argument('--fixture', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    names = ('corpus.jsonl', 'queries.tsv', 'batch-2/document-vectors.jsonl',
             'batch-2/query-vectors.jsonl')
    snapshots = {name: (a.fixture / name).read_bytes() for name in names}
    docs = [json.loads(x) for x in snapshots['corpus.jsonl'].decode('utf-8').splitlines()]
    queries = [line.split('\t', 1) for line in snapshots['queries.tsv'].decode('utf-8').splitlines()]
    rows = [(x['id'], x['title'] + '\n' + x['text']) for x in docs] + [(x[0], x[1]) for x in queries]
    vector_groups = {kind: [json.loads(line) for line in snapshots['batch-2/' + kind + '-vectors.jsonl'].decode('utf-8').splitlines()]
                     for kind in ('document', 'query')}
    check_fixture_ids([doc['id'] for doc in docs], vector_groups['document'], 'document')
    check_fixture_ids([query[0] for query in queries], vector_groups['query'], 'query')
    onnx = vector_groups['document'] + vector_groups['query']
    model = SentenceTransformer(str(a.model), device='cpu', local_files_only=True)
    if model.max_seq_length != 256:
        raise ValueError('unexpected reference sequence limit')
    reference_ids = model.tokenizer([text for _, text in rows], padding=True, truncation=True, max_length=256, return_tensors='np')
    tokenizer = Tokenizer.from_file(str(a.model / 'tokenizer.json'))
    tokenizer.enable_truncation(max_length=256)
    tokenizer.enable_padding(pad_id=0, pad_token='[PAD]')
    encoded = tokenizer.encode_batch([text for _, text in rows])
    compare_tokenizer_inputs(encoded, reference_ids)
    vectors = model.encode([text for _, text in rows], batch_size=2, normalize_embeddings=True, convert_to_numpy=True, show_progress_bar=False)
    observed = np.asarray([row['vector'] for row in onnx])
    differences, cosine = compare_vectors(vectors, observed, len(rows))
    result = {'sentence_transformers': sentence_transformers.__version__, 'transformers': transformers.__version__,
              'torch': torch.__version__, 'max_sequence_length': model.max_seq_length, 'token_ids_equal': True,
              'attention_mask_equal': True, 'token_type_ids_equal': True,
              'fixture_sha256': {name: hashlib.sha256(data).hexdigest() for name, data in snapshots.items()},
              'max_absolute_difference': differences.tolist(), 'cosine_similarity': cosine.tolist(),
              'reference_vectors': vectors.tolist(), 'ids': [key for key, _ in rows]}
    with a.out.open('x', encoding='utf-8') as dest:
        json.dump(result, dest, indent=2, allow_nan=False)
        dest.write('\n')


if __name__ == '__main__':
    main()
