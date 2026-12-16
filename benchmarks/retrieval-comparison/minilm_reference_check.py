#!/usr/bin/env python3
"""Compare ONNX fixture embeddings and token IDs to Sentence Transformers/PyTorch."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
import stat
import tempfile
from pathlib import Path

import numpy as np
import sentence_transformers
import torch
import transformers
from sentence_transformers import SentenceTransformer
from tokenizers import Tokenizer


# Publisher revision 1110a243fdf4706b3f48f1d95db1a4f5529b4d41.
EXPECTED_MODEL_SHA256 = {
    '1_Pooling/config.json': '4be450dde3b0273bb9787637cfbd28fe04a7ba6ab9d36ac48e92b11e350ffc23',
    'config.json': '953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41',
    'config_sentence_transformers.json': '061ca9d39661d6c6d6de5ba27f79a1cd5770ea247f8d46412a68a498dc5ac9f3',
    'model.safetensors': '53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db',
    'modules.json': '84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf',
    'sentence_bert_config.json': 'fc1993fde0a95c24ec6c022539d41cf6e2f7c9721e5415d6fb6897472a9cd4b7',
    'special_tokens_map.json': '303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3',
    'tokenizer.json': 'be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037',
    'tokenizer_config.json': 'acb92769e8195aabd29b7b2137a9e6d6e25c476a4f15aa4355c233426c61576b',
    'vocab.txt': '07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3',
}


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


def read_fixture_file(path, max_bytes=16 * 1024 * 1024):
    """Read a bounded regular fixture file without following its final symlink."""
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > max_bytes:
            raise ValueError(f'fixture is not a bounded regular file: {path}')
        data = source.read(max_bytes + 1)
        if len(data) > max_bytes:
            raise ValueError(f'fixture exceeds size limit: {path}')
        return data


@contextmanager
def snapshot_model_artifacts(root, scratch_root, expected=EXPECTED_MODEL_SHA256, max_artifact_bytes=256 * 1024 * 1024):
    """Copy only expected artifacts and verify the exact copied bytes before loading."""
    if not isinstance(max_artifact_bytes, int) or isinstance(max_artifact_bytes, bool) or max_artifact_bytes < 1:
        raise ValueError('invalid artifact size limit')
    with tempfile.TemporaryDirectory(prefix='minilm-reference-', dir=scratch_root) as directory:
        snapshot = Path(directory)
        for name, digest in expected.items():
            destination = snapshot / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            actual = hashlib.sha256()
            fd = os.open(root / name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
            with os.fdopen(fd, 'rb') as source, destination.open('xb') as target:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode) or info.st_size > max_artifact_bytes:
                    raise ValueError(f'model artifact is not a bounded regular file: {name}')
                size = 0
                while chunk := source.read(min(1024 * 1024, max_artifact_bytes - size + 1)):
                    size += len(chunk)
                    if size > max_artifact_bytes:
                        raise ValueError(f'model artifact exceeds size limit: {name}')
                    actual.update(chunk)
                    target.write(chunk)
            if actual.hexdigest() != digest:
                raise ValueError(f'model artifact hash differs: {name}')
        yield snapshot
        # Detect persistent changes before the caller may publish its report.
        actual_names = {str(path.relative_to(snapshot)) for path in snapshot.rglob('*')
                        if path.is_file() or path.is_symlink()}
        if actual_names != set(expected):
            raise ValueError('snapshot artifact inventory changed')
        for name, digest in expected.items():
            path = snapshot / name
            if path.is_symlink():
                raise ValueError(f'snapshot artifact replaced: {name}')
            actual = hashlib.sha256()
            fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
            with os.fdopen(fd, 'rb') as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode) or info.st_size > max_artifact_bytes:
                    raise ValueError(f'snapshot artifact is not a bounded regular file: {name}')
                size = 0
                while chunk := source.read(min(1024 * 1024, max_artifact_bytes - size + 1)):
                    size += len(chunk)
                    if size > max_artifact_bytes:
                        raise ValueError(f'snapshot artifact exceeds size limit: {name}')
                    actual.update(chunk)
            if actual.hexdigest() != digest:
                raise ValueError(f'snapshot artifact changed: {name}')


def compare_tokenizer_inputs(encoded, reference):
    for name, attribute in (("input_ids", "ids"), ("attention_mask", "attention_mask"),
                            ("token_type_ids", "type_ids")):
        if name not in reference or not np.array_equal(
                np.asarray([getattr(item, attribute) for item in encoded]), reference[name]):
            raise ValueError(f"{name} differs")


def compare_input_trace(trace, groups, tokenizer):
    """Check the recorded ONNX feed at every group and batch boundary."""
    size = trace.get('batch_size')
    if type(size) is not int or size != 2:
        raise ValueError('reference trace batch size must be 2')
    batches = trace.get('batches')
    if not isinstance(batches, list):
        raise ValueError('invalid input trace')
    expected = [(label, group[start:start + size])
                for label, group in groups for start in range(0, len(group), size)]
    if len(batches) != len(expected):
        raise ValueError('input trace batch count differs')
    for recorded, (label, batch) in zip(batches, expected):
        if recorded.get('group') != label or recorded.get('ids') != [key for key, _ in batch]:
            raise ValueError('input trace batch identity differs')
        inputs = recorded.get('inputs')
        if not isinstance(inputs, dict) or set(inputs) != {'input_ids', 'attention_mask', 'token_type_ids'}:
            raise ValueError('input trace names differ')
        reference = tokenizer([text for _, text in batch], padding=True, truncation=True,
                              max_length=256, return_tensors='np')
        metadata = recorded.get('input_metadata')
        if not isinstance(metadata, dict) or set(metadata) != set(inputs):
            raise ValueError('input trace metadata differs')
        for name in inputs:
            if (type(inputs[name]) is not list or any(
                    type(row) is not list or any(type(value) is not int for value in row)
                    for row in inputs[name])):
                raise ValueError(f'input trace {name} differs')
            observed = np.asarray(inputs[name])
            detail = metadata[name]
            if (not isinstance(detail, dict) or set(detail) != {'dtype', 'shape'} or
                    detail['dtype'] != 'int64' or type(detail['shape']) is not list or
                    any(type(n) is not int or n < 0 for n in detail['shape']) or
                    detail['shape'] != list(observed.shape) or observed.dtype.kind not in 'iu' or
                    name not in reference or reference[name].dtype != np.dtype('int64') or
                    detail['shape'] != list(reference[name].shape) or
                    not np.array_equal(observed, reference[name])):
                raise ValueError(f'input trace {name} differs')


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
    p.add_argument('--scratch-root', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    names = ('corpus.jsonl', 'queries.tsv', 'batch-2/document-vectors.jsonl',
             'batch-2/query-vectors.jsonl', 'batch-2/input-trace.json')
    snapshots = {name: read_fixture_file(a.fixture / name) for name in names}
    docs = [strict_json(x) for x in snapshots['corpus.jsonl'].decode('utf-8').splitlines()]
    queries = [line.split('\t', 1) for line in snapshots['queries.tsv'].decode('utf-8').splitlines()]
    rows = [(x['id'], x['title'] + '\n' + x['text']) for x in docs] + [(x[0], x[1]) for x in queries]
    vector_groups = {kind: [strict_json(line) for line in snapshots['batch-2/' + kind + '-vectors.jsonl'].decode('utf-8').splitlines()]
                     for kind in ('document', 'query')}
    check_fixture_ids([doc['id'] for doc in docs], vector_groups['document'], 'document')
    check_fixture_ids([query[0] for query in queries], vector_groups['query'], 'query')
    onnx = vector_groups['document'] + vector_groups['query']
    with snapshot_model_artifacts(a.model, a.scratch_root) as snapshot:
        model = SentenceTransformer(str(snapshot), device='cpu', local_files_only=True)
        if model.max_seq_length != 256:
            raise ValueError('unexpected reference sequence limit')
        reference_ids = model.tokenizer([text for _, text in rows], padding=True, truncation=True, max_length=256, return_tensors='np')
        tokenizer = Tokenizer.from_file(str(snapshot / 'tokenizer.json'))
        tokenizer.enable_truncation(max_length=256)
        tokenizer.enable_padding(pad_id=0, pad_token='[PAD]')
        encoded = tokenizer.encode_batch([text for _, text in rows])
        compare_tokenizer_inputs(encoded, reference_ids)
        trace = strict_json(snapshots['batch-2/input-trace.json'])
        compare_input_trace(trace, [('document', rows[:len(docs)]), ('query', rows[len(docs):])], model.tokenizer)
        vectors = model.encode([text for _, text in rows], batch_size=2, normalize_embeddings=True, convert_to_numpy=True, show_progress_bar=False)
        observed = np.asarray([row['vector'] for row in onnx])
        differences, cosine = compare_vectors(vectors, observed, len(rows))
        result = {'sentence_transformers': sentence_transformers.__version__, 'transformers': transformers.__version__,
                  'torch': torch.__version__, 'max_sequence_length': model.max_seq_length, 'combined_batch_token_ids_equal': True, 'onnx_input_trace_matches_reference': True,
                  'combined_batch_attention_mask_equal': True, 'combined_batch_token_type_ids_equal': True,
                  'fixture_sha256': {name: hashlib.sha256(data).hexdigest() for name, data in snapshots.items()},
                  'max_absolute_difference': differences.tolist(), 'cosine_similarity': cosine.tolist(),
                  'reference_vectors': vectors.tolist(), 'ids': [key for key, _ in rows]}
    with a.out.open('x', encoding='utf-8') as dest:
        json.dump(result, dest, indent=2, allow_nan=False)
        dest.write('\n')


if __name__ == '__main__':
    main()
