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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--model', type=Path, required=True)
    p.add_argument('--fixture', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    docs = [json.loads(x) for x in (a.fixture / 'corpus.jsonl').read_text().splitlines()]
    queries = [line.split('\t', 1) for line in (a.fixture / 'queries.tsv').read_text().splitlines()]
    rows = [(x['id'], x['title'] + '\n' + x['text']) for x in docs] + [(x[0], x[1]) for x in queries]
    onnx = []
    for kind in ('document', 'query'):
        onnx.extend(json.loads(line) for line in (a.fixture / 'batch-2' / (kind + '-vectors.jsonl')).read_text().splitlines())
    if [key for key, _ in rows] != [row['id'] for row in onnx]:
        raise ValueError('fixture IDs differ')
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
    differences = np.max(np.abs(vectors - observed), axis=1)
    cosine = np.sum(vectors * observed, axis=1) / (np.linalg.norm(vectors, axis=1) * np.linalg.norm(observed, axis=1))
    result = {'sentence_transformers': sentence_transformers.__version__, 'transformers': transformers.__version__,
              'torch': torch.__version__, 'max_sequence_length': model.max_seq_length, 'token_ids_equal': True,
              'attention_mask_equal': True, 'token_type_ids_equal': True,
              'fixture_sha256': {name: hashlib.sha256((a.fixture / name).read_bytes()).hexdigest() for name in ('corpus.jsonl', 'queries.tsv')},
              'max_absolute_difference': differences.tolist(), 'cosine_similarity': cosine.tolist(),
              'reference_vectors': vectors.tolist(), 'ids': [key for key, _ in rows]}
    with a.out.open('x', encoding='utf-8') as dest:
        json.dump(result, dest, indent=2, allow_nan=False)
        dest.write('\n')
    if max(differences) > 1e-4 or min(cosine) < 0.99999:
        raise ValueError('ONNX and reference embeddings differ beyond tolerance')


if __name__ == '__main__':
    main()
