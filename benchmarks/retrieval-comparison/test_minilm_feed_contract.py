"""Independent synthetic controls for the declared ONNX feed contract."""
import importlib
import sys
import types
import unittest
from unittest import mock
import numpy as np


class FeedContract(unittest.TestCase):
    def test_names_types_rank_and_static_dimensions(self):
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'onnxruntime': types.ModuleType('onnxruntime'), 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            names = ('input_ids', 'attention_mask', 'token_type_ids')
            contract = [types.SimpleNamespace(name=n, type='tensor(int64)', shape=['batch', 3]) for n in names]
            feed = {n: np.ones((2, 3), dtype=np.int64) for n in names}
            module.validate_feed(contract, feed)
            invalid = [
                (contract[:-1], feed),
                ([types.SimpleNamespace(name=n, type='tensor(int32)', shape=['batch', 3]) for n in names], feed),
                ([types.SimpleNamespace(name=n, type='tensor(int64)', shape=[3]) for n in names], feed),
                ([types.SimpleNamespace(name=n, type='tensor(int64)', shape=['batch', 4]) for n in names], feed),
                ([types.SimpleNamespace(name=n, type='tensor(int64)', shape=[True, 3]) for n in names], feed),
                (contract, dict(feed, input_ids=np.ones((2, 3), dtype=np.int32))),
                (contract, dict(feed, input_ids=np.ones((2, 0), dtype=np.int64))),
                (contract, dict(feed, attention_mask=np.ones((1, 3), dtype=np.int64))),
                (contract, {names[0]: feed[names[0]]}),
            ]
            for declared, actual in invalid:
                with self.subTest(declared=declared, keys=list(actual)), self.assertRaises(ValueError):
                    module.validate_feed(declared, actual)
            unnamed = [types.SimpleNamespace(name=n, type='tensor(int64)', shape=[None, None]) for n in names]
            module.validate_feed(unnamed, feed)
            with self.assertRaises(ValueError):
                module.validate_feed(unnamed, dict(feed, attention_mask=np.ones((1, 3), dtype=np.int64)))
            with self.assertRaises(ValueError):
                module.validate_feed(unnamed, dict(feed, token_type_ids=np.ones((2, 4), dtype=np.int64)))
            repeated = [types.SimpleNamespace(name=n, type='tensor(int64)', shape=['same', 'same']) for n in names]
            with self.assertRaises(ValueError):
                module.validate_feed(repeated, feed)


if __name__ == '__main__':
    unittest.main()
