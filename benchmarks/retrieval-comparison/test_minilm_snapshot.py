import hashlib
import importlib
import io
import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock


class SnapshotTest(unittest.TestCase):
    def test_hidden_shape_rejects_broadcasting(self):
        numpy = types.ModuleType('numpy')
        ort = types.ModuleType('onnxruntime')
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            shape = lambda value: types.SimpleNamespace(shape=value)
            module.validate_hidden_shape(shape((2, 3, 384)), shape((2, 3)), 2)
            for hidden, mask in [((1, 3, 384), (2, 3)), ((2, 1, 384), (2, 3)),
                                 ((2, 3, 1), (2, 3)), ((2, 0, 384), (2, 0)),
                                 ((2, 3, 384), (3,))]:
                with self.subTest(hidden=hidden, mask=mask), self.assertRaises(ValueError):
                    module.validate_hidden_shape(shape(hidden), shape(mask), 2)

    def test_receipt_binds_input_bytes_used_for_parsing(self):
        numpy = types.ModuleType('numpy')
        numpy.__version__ = 'stub'
        ort = types.ModuleType('onnxruntime')
        ort.__version__ = 'stub'
        session = mock.Mock()
        session.get_inputs.return_value = [types.SimpleNamespace(name=n) for n in ('input_ids', 'attention_mask', 'token_type_ids')]
        session.get_providers.return_value = ['stub']
        ort.InferenceSession = mock.Mock(return_value=session)
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.__version__ = 'stub'
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                corpus, documents, queries = (root / n for n in ('corpus', 'documents', 'queries'))
                original = b'{"id":"d","title":"","text":"original"}\n'
                corpus.write_bytes(original)
                documents.write_text('d\n')
                queries.write_text('q\tquery\n')
                (root / 'onnx').mkdir()
                model, tokenizer = root / 'onnx/model.onnx', root / 'tokenizer.json'
                model.write_bytes(b'model-original')
                tokenizer.write_bytes(b'tokenizer-original')
                old_read = Path.read_bytes
                def changing_read(path):
                    data = old_read(path)
                    if path in (model, tokenizer):
                        path.write_bytes(b'replaced')
                    if path == corpus:
                        path.write_bytes(b'{"id":"d","title":"","text":"changed"}\n')
                    return data
                args = ['minilm_vectors', '--corpus', str(corpus), '--documents', str(documents), '--queries', str(queries), '--model-dir', str(root), '--out', str(root / 'out')]
                old_open = Path.open
                class ReplacingWriter:
                    def __init__(self, path, stream):
                        self.path, self.stream = path, stream
                    def __enter__(self):
                        return self.stream.__enter__()
                    def __exit__(self, *exc):
                        result = self.stream.__exit__(*exc)
                        self.path.write_bytes(b'substituted')
                        return result
                def replacing_open(path, *args, **kwargs):
                    stream = old_open(path, *args, **kwargs)
                    if path.name.endswith('-vectors.jsonl') and args and args[0] == 'xb':
                        return ReplacingWriter(path, stream)
                    return stream
                with mock.patch.object(Path, 'open', replacing_open), mock.patch.object(module, 'read_inputs', wraps=module.read_inputs) as parse, mock.patch.object(Path, 'read_bytes', changing_read), mock.patch.object(module, 'MODEL_SHA', hashlib.sha256(b'model-original').hexdigest()), mock.patch.object(module, 'TOKENIZER_SHA', hashlib.sha256(b'tokenizer-original').hexdigest()), mock.patch.object(sys, 'argv', args), mock.patch('builtins.range', return_value=[]):
                    with self.assertRaises(SystemExit):
                        module.main()
                self.assertEqual(parse.call_args.args[0], original)
                tokenizers.Tokenizer.from_str.assert_called_once_with('tokenizer-original')
                ort.InferenceSession.assert_called_once_with(b'model-original', providers=['CPUExecutionProvider'])
                self.assertFalse((root / 'out' / 'receipt.json').exists())
                for label in ('document', 'query'):
                    self.assertEqual((root / 'out' / (label + '-vectors.jsonl')).read_bytes(), b'substituted')
                output = io.BytesIO()
                digest = hashlib.sha256()
                module.write_vector(output, digest, 'd', [1.0, 2.0])
                self.assertEqual(digest.hexdigest(), hashlib.sha256(output.getvalue()).hexdigest())
                self.assertEqual(json.loads(output.getvalue()), {'id': 'd', 'vector': [1.0, 2.0]})
                self.assertNotEqual(hashlib.sha256(original).hexdigest(), hashlib.sha256(corpus.read_bytes()).hexdigest())

    def test_output_recheck_rejects_changed_content_and_symlink(self):
        numpy = types.ModuleType('numpy')
        ort = types.ModuleType('onnxruntime')
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'vectors'
                path.write_bytes(b'abc')
                digest = hashlib.sha256(b'abc').hexdigest()
                module.recheck_output(path, 3, digest)
                path.write_bytes(b'xyz')
                with self.assertRaises(ValueError):
                    module.recheck_output(path, 3, digest)
                path.unlink()
                path.symlink_to('missing')
                with self.assertRaises(OSError):
                    module.recheck_output(path, 3, digest)


if __name__ == '__main__':
    unittest.main()
