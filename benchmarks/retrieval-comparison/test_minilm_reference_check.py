import importlib
import sys
import types
import unittest
from unittest import mock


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


if __name__ == '__main__':
    unittest.main()
