import importlib
import sys
import types
import unittest
from unittest import mock
import tempfile
from pathlib import Path


class ReferenceInputsTest(unittest.TestCase):
    def test_matching_missing_and_changed_inputs(self):
        numpy = types.ModuleType('numpy')
        numpy.asarray = lambda value: value
        numpy.array_equal = lambda left, right: left == right
        sentence = types.ModuleType('sentence_transformers')
        sentence.SentenceTransformer = object
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = object
        dependencies = {'numpy': numpy, 'sentence_transformers': sentence,
                        'torch': types.ModuleType('torch'),
                        'transformers': types.ModuleType('transformers'),
                        'tokenizers': tokenizers}
        with mock.patch.dict(sys.modules, dependencies):
            sys.modules.pop('minilm_reference_check', None)
            module = importlib.import_module('minilm_reference_check')
            encoded = [types.SimpleNamespace(ids=[101, 102], attention_mask=[1, 1], type_ids=[0, 0]),
                       types.SimpleNamespace(ids=[101, 0], attention_mask=[1, 0], type_ids=[0, 0])]
            expected = {'input_ids': [[101, 102], [101, 0]],
                        'attention_mask': [[1, 1], [1, 0]],
                        'token_type_ids': [[0, 0], [0, 0]]}
            module.compare_tokenizer_inputs(encoded, expected)
            for name in expected:
                with self.subTest(name=name, case='missing'):
                    reference = dict(expected)
                    del reference[name]
                    with self.assertRaisesRegex(ValueError, name + ' differs'):
                        module.compare_tokenizer_inputs(encoded, reference)
                with self.subTest(name=name, case='changed'):
                    reference = dict(expected)
                    reference[name] = [[9, 9], [9, 9]]
                    with self.assertRaisesRegex(ValueError, name + ' differs'):
                        module.compare_tokenizer_inputs(encoded, reference)


class ReferenceVectorsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        import numpy
        sentence = types.ModuleType('sentence_transformers')
        sentence.SentenceTransformer = object
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = object
        dependencies = {'numpy': numpy, 'sentence_transformers': sentence,
                        'torch': types.ModuleType('torch'),
                        'transformers': types.ModuleType('transformers'),
                        'tokenizers': tokenizers}
        for dependency in (sentence, dependencies['torch'], dependencies['transformers']):
            dependency.__version__ = 'stub'
        with mock.patch.dict(sys.modules, dependencies):
            sys.modules.pop('minilm_reference_check', None)
            cls.module = importlib.import_module('minilm_reference_check')

    def test_fixture_file_bounds_and_type(self):
        import os
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'fixture'
            path.write_bytes(b'1234')
            self.assertEqual(self.module.read_fixture_file(path, 4), b'1234')
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                self.module.read_fixture_file(path, 3)
            original_fstat = os.fstat
            def grow_after_stat(fd):
                info = original_fstat(fd)
                path.write_bytes(b'12345')
                return info
            with mock.patch.object(self.module.os, 'fstat', side_effect=grow_after_stat):
                with self.assertRaisesRegex(ValueError, 'exceeds size limit'):
                    self.module.read_fixture_file(path, 4)
            path.unlink()
            os.mkfifo(path)
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                self.module.read_fixture_file(path, 4)
            path.unlink()
            target = Path(directory) / 'target'
            target.write_bytes(b'1234')
            path.symlink_to(target)
            with self.assertRaises(OSError):
                self.module.read_fixture_file(path, 4)

    def test_snapshot_verifies_bytes_and_excludes_extra_files(self):
        import hashlib
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.mkdir()
            (source / 'artifact').write_bytes(b'expected')
            (source / 'extra').write_bytes(b'untrusted')
            expected = {'artifact': hashlib.sha256(b'expected').hexdigest()}
            with self.module.snapshot_model_artifacts(source, root, expected) as snapshot:
                (source / 'artifact').write_bytes(b'altered')
                self.assertEqual((snapshot / 'artifact').read_bytes(), b'expected')
                self.assertFalse((snapshot / 'extra').exists())
            with self.assertRaisesRegex(ValueError, 'artifact hash differs'):
                with self.module.snapshot_model_artifacts(source, root, expected):
                    pass

    def test_snapshot_rejects_oversized_and_nonregular_sources(self):
        import hashlib
        import os
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.mkdir()
            artifact = source / 'artifact'
            artifact.write_bytes(b'12345')
            expected = {'artifact': hashlib.sha256(b'12345').hexdigest()}
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                with self.module.snapshot_model_artifacts(source, root, expected, 4):
                    pass
            artifact.unlink()
            os.mkfifo(artifact)
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                with self.module.snapshot_model_artifacts(source, root, expected, 5):
                    pass
            artifact.unlink()
            artifact.symlink_to(root / 'missing')
            with self.assertRaises(OSError):
                with self.module.snapshot_model_artifacts(source, root, expected, 5):
                    pass
            (source / 'artifact').unlink()
            with self.assertRaises(FileNotFoundError):
                with self.module.snapshot_model_artifacts(source, root, expected):
                    pass

    def test_snapshot_rejects_persistent_changes(self):
        import hashlib
        import os
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.mkdir()
            (source / 'artifact').write_bytes(b'expected')
            expected = {'artifact': hashlib.sha256(b'expected').hexdigest()}
            with self.assertRaisesRegex(ValueError, 'artifact changed'):
                with self.module.snapshot_model_artifacts(source, root, expected) as snapshot:
                    (snapshot / 'artifact').write_bytes(b'changed')
            with self.assertRaisesRegex(ValueError, 'inventory changed'):
                with self.module.snapshot_model_artifacts(source, root, expected) as snapshot:
                    (snapshot / 'extra').write_bytes(b'extra')
            with self.assertRaisesRegex(ValueError, 'inventory changed'):
                with self.module.snapshot_model_artifacts(source, root, expected) as snapshot:
                    (snapshot / 'artifact').unlink()
                    os.mkfifo(snapshot / 'artifact')

    def test_snapshot_detects_growth_after_stat_and_cleans_up(self):
        import hashlib
        import os
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.mkdir()
            artifact = source / 'artifact'
            artifact.write_bytes(b'1234')
            expected = {'artifact': hashlib.sha256(b'1234').hexdigest()}
            real_fstat = os.fstat

            def grow_after_stat(fd):
                info = real_fstat(fd)
                with artifact.open('ab') as output:
                    output.write(b'5')
                return info

            with mock.patch.object(self.module.os, 'fstat', side_effect=grow_after_stat):
                with self.assertRaisesRegex(ValueError, 'exceeds size limit'):
                    with self.module.snapshot_model_artifacts(source, root, expected, 4):
                        self.fail('oversized artifact accepted')
            self.assertEqual(sorted(p.name for p in root.iterdir()), ['source'])

    def test_snapshot_recheck_detects_growth_after_stat(self):
        import hashlib
        import os
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.mkdir()
            (source / 'artifact').write_bytes(b'1234')
            expected = {'artifact': hashlib.sha256(b'1234').hexdigest()}
            real_fstat = os.fstat

            patcher = None
            try:
                with self.assertRaisesRegex(ValueError, 'snapshot artifact exceeds size limit'):
                    with self.module.snapshot_model_artifacts(source, root, expected, 4) as snapshot:
                        def grow_after_stat(fd):
                            info = real_fstat(fd)
                            with (snapshot / 'artifact').open('ab') as output:
                                output.write(b'5')
                            return info
                        patcher = mock.patch.object(self.module.os, 'fstat', side_effect=grow_after_stat)
                        patcher.start()
            finally:
                if patcher:
                    patcher.stop()
            self.assertEqual(sorted(p.name for p in root.iterdir()), ['source'])

    def test_vector_validation(self):
        compare = self.module.compare_vectors
        compare([[1, 0], [0, 1]], [[1, 0], [0, 1]], 2, dimension=2)
        for reference, observed, count in [
                ([[1, 0], [0, 1]], [[1, 0]], 2),
                ([[1, 0]], [[1], [0]], 1),
                ([], [], 0),
                ([[0, 0]], [[0, 0]], 1),
                ([[1, 0]], [[float('nan'), 0]], 1),
                ([[float('inf'), 0]], [[1, 0]], 1),
                ([[1, 0]], [[0, 1]], 1)]:
            with self.subTest(reference=reference, observed=observed):
                with self.assertRaises(ValueError):
                    compare(reference, observed, count, dimension=2)
        with self.assertRaisesRegex(ValueError, 'shapes'):
            compare([[1, 0]], [[1, 0]], 1)

    def test_strict_fixture_json(self):
        parse = self.module.strict_json
        self.assertEqual(parse(b'{"batches":[]}'), {'batches': []})
        for raw in (b'{"batch_size":1,"batch_size":2}',
                    b'{"batches":[{"ids":[],"ids":["q"]}]}',
                    b'{"x":NaN}', b'{"x":Infinity}', b'{"x":-Infinity}'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                parse(raw)

    def test_input_trace_checks_each_boundary_and_array(self):
        check = self.module.compare_input_trace
        np = self.module.np
        groups = [('document', [('d1', 'long'), ('d2', 'short'), ('d3', 'last')]),
                  ('query', [('q1', 'query')])]
        def tokenizer(texts, **kwargs):
            length = max(len(text) for text in texts)
            ids = [[len(text)] * len(text) + [0] * (length - len(text)) for text in texts]
            mask = [[1] * len(text) + [0] * (length - len(text)) for text in texts]
            return {'input_ids': np.asarray(ids), 'attention_mask': np.asarray(mask),
                    'token_type_ids': np.zeros((len(texts), length), dtype=int)}
        batches = []
        for label, rows in groups:
            for start in range(0, len(rows), 2):
                batch = rows[start:start + 2]
                arrays = tokenizer([text for _, text in batch])
                batches.append({'group': label, 'ids': [key for key, _ in batch],
                                'inputs': {key: value.tolist() for key, value in arrays.items()},
                                'input_metadata': {key: {'dtype': str(value.dtype), 'shape': list(value.shape)}
                                                   for key, value in arrays.items()}})
        trace = {'batch_size': 2, 'batches': batches}
        check(trace, groups, tokenizer)
        for size in (1, 3, True, 2.0):
            with self.subTest(batch_size=size), self.assertRaisesRegex(ValueError, 'batch size must be 2'):
                check({'batch_size': size, 'batches': batches}, groups, tokenizer)
        import copy
        for mutation in ('mask', 'identity', 'missing', 'extra', 'float', 'boolean', 'dtype', 'shape', 'metadata'):
            bad = copy.deepcopy(trace)
            if mutation == 'mask': bad['batches'][0]['inputs']['attention_mask'][0][0] = 0
            if mutation == 'identity': bad['batches'][1]['group'] = 'query'
            if mutation == 'missing': bad['batches'].pop()
            if mutation == 'extra': bad['batches'].append(bad['batches'][0])
            if mutation == 'float': bad['batches'][0]['inputs']['input_ids'][0][0] = 4.0
            if mutation == 'boolean': bad['batches'][0]['inputs']['attention_mask'][0][0] = True
            if mutation == 'dtype': bad['batches'][0]['input_metadata']['input_ids']['dtype'] = 'int32'
            if mutation == 'shape': bad['batches'][0]['input_metadata']['input_ids']['shape'] = [1, 4]
            if mutation == 'metadata': del bad['batches'][0]['input_metadata']
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                check(bad, groups, tokenizer)

    def test_fixture_ids_are_unique_and_checked_per_group(self):
        check = self.module.check_fixture_ids
        check(['shared'], [{'id': 'shared'}], 'document')
        check(['shared'], [{'id': 'shared'}], 'query')
        for expected, observed in [(['a', 'a'], [{'id': 'a'}, {'id': 'a'}]),
                                   ([''], [{'id': ''}]),
                                   (['a'], []), ([], [{'id': 'a'}])]:
            with self.subTest(expected=expected, observed=observed):
                with self.assertRaises(ValueError):
                    check(expected, observed, 'document')

    def test_report_hashes_the_bytes_compared(self):
        import hashlib
        import json
        module = self.module
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'batch-2').mkdir()
            contents = {
                'corpus.jsonl': b'{"id":"d","title":"t","text":"x"}\n',
                'queries.tsv': b'q\tquery\n',
                'batch-2/input-trace.json': b'{}',
                'batch-2/document-vectors.jsonl': (json.dumps({'id': 'd', 'vector': [1] + [0] * 383}) + '\n').encode(),
                'batch-2/query-vectors.jsonl': (json.dumps({'id': 'q', 'vector': [1] + [0] * 383}) + '\n').encode(),
            }
            for name, data in contents.items():
                (root / name).write_bytes(data)
            model = mock.Mock(max_seq_length=256)
            def encode(*args, **kwargs):
                for name in contents:
                    (root / name).write_bytes(b'replaced')
                return module.np.asarray([[1] + [0] * 383] * 2)
            model.encode.side_effect = encode
            output = root / 'result.json'
            with mock.patch.object(sys, 'argv', ['check', '--model', str(root), '--fixture', str(root), '--scratch-root', str(root), '--out', str(output)]), \
                 mock.patch.object(module, 'snapshot_model_artifacts', return_value=__import__('contextlib').nullcontext(root)), \
                 mock.patch.object(module, 'SentenceTransformer', return_value=model), \
                 mock.patch.object(module, 'Tokenizer'), \
                 mock.patch.object(module, 'compare_tokenizer_inputs'), \
                 mock.patch.object(module, 'compare_input_trace'):
                module.main()
            self.assertEqual(json.loads(output.read_text())['fixture_sha256'],
                             {name: hashlib.sha256(data).hexdigest() for name, data in contents.items()})

    def test_main_loads_model_and_tokenizer_from_snapshot(self):
        import hashlib
        import json
        module = self.module
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'model'
            source.mkdir()
            (source / 'tokenizer.json').write_bytes(b'verified')
            (source / 'extra').write_bytes(b'untrusted')
            (root / 'batch-2').mkdir()
            (root / 'batch-2' / 'input-trace.json').write_text('{}')
            (root / 'corpus.jsonl').write_text('{"id":"d","title":"t","text":"x"}\n')
            (root / 'queries.tsv').write_text('q\tquery\n')
            vector = [1] + [0] * 383
            for kind, key in [('document', 'd'), ('query', 'q')]:
                (root / 'batch-2' / (kind + '-vectors.jsonl')).write_text(
                    json.dumps({'id': key, 'vector': vector}) + '\n')
            model = mock.Mock(max_seq_length=256)
            model.encode.return_value = module.np.asarray([vector, vector])
            snapshot = module.snapshot_model_artifacts
            expected = {'tokenizer.json': hashlib.sha256(b'verified').hexdigest()}
            seen = []
            def load_model(path, **kwargs):
                seen.append(Path(path))
                self.assertNotEqual(Path(path), source)
                self.assertFalse((Path(path) / 'extra').exists())
                (source / 'tokenizer.json').write_bytes(b'replaced')
                return model
            def load_tokenizer(path):
                self.assertEqual(Path(path).parent, seen[0])
                self.assertEqual(Path(path).read_bytes(), b'verified')
                return mock.Mock()
            with mock.patch.object(sys, 'argv', ['check', '--model', str(source), '--fixture', str(root), '--scratch-root', str(root), '--out', str(root / 'result')]), \
                 mock.patch.object(module, 'snapshot_model_artifacts', side_effect=lambda a, b: snapshot(a, b, expected)), \
                 mock.patch.object(module, 'SentenceTransformer', side_effect=load_model), \
                 mock.patch.object(module, 'Tokenizer') as tokenizer, \
                 mock.patch.object(module, 'compare_tokenizer_inputs'), \
                 mock.patch.object(module, 'compare_input_trace'):
                tokenizer.from_file.side_effect = load_tokenizer
                module.main()
            self.assertEqual(len(seen), 1)
            self.assertFalse(seen[0].exists())

    def test_snapshot_mutation_prevents_report_publication(self):
        import hashlib
        import json
        module = self.module
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'model'
            source.mkdir()
            (source / 'tokenizer.json').write_bytes(b'verified')
            (root / 'batch-2').mkdir()
            (root / 'batch-2' / 'input-trace.json').write_text('{}')
            (root / 'corpus.jsonl').write_text('{"id":"d","title":"t","text":"x"}\n')
            (root / 'queries.tsv').write_text('q\tquery\n')
            vector = [1] + [0] * 383
            for kind, key in [('document', 'd'), ('query', 'q')]:
                (root / 'batch-2' / (kind + '-vectors.jsonl')).write_text(
                    json.dumps({'id': key, 'vector': vector}) + '\n')
            model = mock.Mock(max_seq_length=256)
            model.encode.return_value = module.np.asarray([vector, vector])
            snapshot = module.snapshot_model_artifacts
            expected = {'tokenizer.json': hashlib.sha256(b'verified').hexdigest()}
            output = root / 'result'
            def load_model(path, **kwargs):
                (Path(path) / 'tokenizer.json').write_bytes(b'mutated')
                return model
            with mock.patch.object(sys, 'argv', ['check', '--model', str(source), '--fixture', str(root), '--scratch-root', str(root), '--out', str(output)]), \
                 mock.patch.object(module, 'snapshot_model_artifacts', side_effect=lambda a, b: snapshot(a, b, expected)), \
                 mock.patch.object(module, 'SentenceTransformer', side_effect=load_model), \
                 mock.patch.object(module, 'Tokenizer'), \
                 mock.patch.object(module, 'compare_tokenizer_inputs'), \
                 mock.patch.object(module, 'compare_input_trace'):
                with self.assertRaisesRegex(ValueError, 'snapshot artifact changed'):
                    module.main()
            self.assertFalse(output.exists())

    def test_rejection_does_not_publish(self):
        module = self.module
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'batch-2').mkdir()
            (root / 'batch-2' / 'input-trace.json').write_text('{}')
            (root / 'corpus.jsonl').write_text('{"id":"d","title":"t","text":"x"}\n')
            (root / 'queries.tsv').write_text('q\tquery\n')
            import json
            observed = [0, 1] + [0] * 382
            (root / 'batch-2' / 'document-vectors.jsonl').write_text(json.dumps({'id': 'd', 'vector': observed}) + '\n')
            (root / 'batch-2' / 'query-vectors.jsonl').write_text(json.dumps({'id': 'q', 'vector': observed}) + '\n')
            model = mock.Mock(max_seq_length=256)
            model.encode.return_value = [[1, 0] + [0] * 382] * 2
            output = root / 'result.json'
            with mock.patch.object(sys, 'argv', ['check', '--model', str(root), '--fixture', str(root), '--scratch-root', str(root), '--out', str(output)]), \
                 mock.patch.object(module, 'snapshot_model_artifacts', return_value=__import__('contextlib').nullcontext(root)), \
                 mock.patch.object(module, 'SentenceTransformer', return_value=model), \
                 mock.patch.object(module, 'Tokenizer'), \
                 mock.patch.object(module, 'compare_tokenizer_inputs'), \
                 mock.patch.object(module, 'compare_input_trace'):
                with self.assertRaisesRegex(ValueError, 'beyond tolerance'):
                    module.main()
            self.assertFalse(output.exists())


if __name__ == '__main__':
    unittest.main()
