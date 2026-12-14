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
        with mock.patch.dict(sys.modules, dependencies):
            sys.modules.pop('minilm_reference_check', None)
            cls.module = importlib.import_module('minilm_reference_check')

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

    def test_rejection_does_not_publish(self):
        module = self.module
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'batch-2').mkdir()
            (root / 'corpus.jsonl').write_text('{"id":"d","title":"t","text":"x"}\n')
            (root / 'queries.tsv').write_text('q\tquery\n')
            import json
            observed = [0, 1] + [0] * 382
            (root / 'batch-2' / 'document-vectors.jsonl').write_text(json.dumps({'id': 'd', 'vector': observed}) + '\n')
            (root / 'batch-2' / 'query-vectors.jsonl').write_text(json.dumps({'id': 'q', 'vector': observed}) + '\n')
            model = mock.Mock(max_seq_length=256)
            model.encode.return_value = [[1, 0] + [0] * 382] * 2
            output = root / 'result.json'
            with mock.patch.object(sys, 'argv', ['check', '--model', str(root), '--fixture', str(root), '--out', str(output)]), \
                 mock.patch.object(module, 'SentenceTransformer', return_value=model), \
                 mock.patch.object(module, 'Tokenizer'), \
                 mock.patch.object(module, 'compare_tokenizer_inputs'):
                with self.assertRaisesRegex(ValueError, 'beyond tolerance'):
                    module.main()
            self.assertFalse(output.exists())


if __name__ == '__main__':
    unittest.main()
