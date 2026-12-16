"""Numerical checks for the MiniLM pooling contract; no model is loaded."""
import importlib
import sys
import types
import unittest
from unittest import mock

import numpy as np


class PoolingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'onnxruntime': types.ModuleType('onnxruntime'),
                                          'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            cls.module = importlib.import_module('minilm_vectors')

    def test_masked_mean_and_normalization(self):
        hidden = np.zeros((2, 2, 384), dtype=np.float32)
        hidden[0, 0, :2] = (3, 4)
        hidden[0, 1, :2] = (100, 100)  # padding must not contribute
        hidden[1, 0, :2] = (1, 0)
        hidden[1, 1, :2] = (0, 1)
        result = self.module.pool_hidden(hidden, np.array([[1, 0], [1, 1]]), 2)
        np.testing.assert_allclose(result[0, :2], [0.6, 0.8], rtol=1e-6)
        np.testing.assert_allclose(result[1, :2], [2**-0.5, 2**-0.5], rtol=1e-6)
        np.testing.assert_allclose(np.linalg.norm(result, axis=1), [1, 1], rtol=1e-6)

    def test_rejects_invalid_inputs(self):
        valid = np.ones((1, 2, 384), dtype=np.float32)
        cases = [(valid, [[0, 0]]), (valid, [[1, 2]]),
                 (valid.astype(np.float64), [[1, 1]]),
                 (valid.astype(np.int64), [[1, 1]]),
                 (np.full_like(valid, np.nan), [[1, 1]]),
                 (np.zeros_like(valid), [[1, 1]]),
                 (np.full_like(valid, 1e30), [[1, 1]])]
        for hidden, mask in cases:
            with self.subTest(mask=mask, first=hidden.flat[0]), self.assertRaises(ValueError):
                self.module.pool_hidden(hidden, np.array(mask), 1)


if __name__ == '__main__':
    unittest.main()
