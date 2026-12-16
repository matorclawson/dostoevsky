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
    def test_success_receipt_binds_generated_vectors(self):
        numpy = types.ModuleType('numpy')
        numpy.__version__ = 'stub'
        numpy.int64 = object()
        numpy.dtype = lambda value: value
        class Array(list):
            dtype = 'int64'
            @property
            def shape(self):
                return (len(self), len(self[0]))
            def tolist(self):
                return list(self)
        numpy.asarray = lambda value, dtype=None: Array(value)
        ort = types.ModuleType('onnxruntime')
        ort.__version__ = 'stub'
        session = mock.Mock()
        session.get_outputs.return_value = [types.SimpleNamespace(name='last_hidden_state', type='tensor(float)', shape=['batch_size', 'sequence_length', 384])]
        session.run.return_value = [object()]
        session.get_inputs.return_value = [types.SimpleNamespace(name=n, type='tensor(int64)', shape=['batch', 'sequence']) for n in ('input_ids', 'attention_mask', 'token_type_ids')]
        session.get_providers.return_value = ['stub']
        ort.InferenceSession = mock.Mock(return_value=session)
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.__version__ = 'stub'
        tokenizers.Tokenizer = mock.Mock()
        tokenizers.Tokenizer.from_str.return_value.encode_batch.return_value = [types.SimpleNamespace(ids=[1], attention_mask=[1], type_ids=[0], overflowing=[])]
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'onnx').mkdir()
                (root / 'onnx/model.onnx').write_bytes(b'model')
                (root / 'tokenizer.json').write_bytes(b'tokenizer')
                (root / 'corpus').write_text('{"id":"d","title":"","text":"text"}\n')
                (root / 'documents').write_text('d\n')
                (root / 'queries').write_text('q\tquery\n')
                args = ['minilm_vectors', '--corpus', str(root / 'corpus'), '--documents', str(root / 'documents'), '--queries', str(root / 'queries'), '--model-dir', str(root), '--out', str(root / 'out'), '--trace-inputs']
                vector = types.SimpleNamespace(tolist=lambda: [1.0, 2.0])
                with mock.patch.object(module, 'MODEL_SHA', hashlib.sha256(b'model').hexdigest()), mock.patch.object(module, 'TOKENIZER_SHA', hashlib.sha256(b'tokenizer').hexdigest()), mock.patch.object(module, 'pool_hidden', return_value=[vector]), mock.patch.object(sys, 'argv', args):
                    module.main()
                receipt = json.loads((root / 'out/receipt.json').read_text())
                trace = (root / 'out/input-trace.json').read_bytes()
                self.assertEqual(receipt['input_trace_sha256'], hashlib.sha256(trace).hexdigest())
                batches = json.loads(trace)['batches']
                self.assertEqual([b['group'] for b in batches], ['document', 'query'])
                for batch, call in zip(batches, session.run.call_args_list):
                    self.assertEqual(call.args[0], ['last_hidden_state'])
                    self.assertEqual(batch['inputs'], {k: v.tolist() for k, v in call.args[1].items()})
                    self.assertEqual(batch['input_metadata'], {k: {'dtype': str(v.dtype), 'shape': list(v.shape)} for k, v in call.args[1].items()})
                for label, key in [('document', 'd'), ('query', 'q')]:
                    raw = (root / 'out' / (label + '-vectors.jsonl')).read_bytes()
                    self.assertEqual(json.loads(raw), {'id': key, 'vector': [1.0, 2.0]})
                    self.assertEqual(receipt['counts'][label]['sha256'], hashlib.sha256(raw).hexdigest())
                    self.assertEqual(receipt['counts'][label]['rows'], 1)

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

    def test_output_contract(self):
        numpy, ort, tokenizers = (types.ModuleType(x) for x in ('numpy', 'onnxruntime', 'tokenizers'))
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            make = lambda name='last_hidden_state', kind='tensor(float)', shape=['batch_size', 'sequence_length', 384]: types.SimpleNamespace(name=name, type=kind, shape=shape)
            module.validate_output_contract([make()])
            for outputs in ([], [make(), make()], [make(name='other')], [make(kind='tensor(double)')], [make(shape=[384])], [make(shape=['batch_size', 'sequence_length', True])], [make(shape=['batch_size', 'sequence_length', 383])], [make(shape=['sequence_length', 'batch_size', 384])], [make(shape=[None, 'sequence_length', 384])]):
                with self.subTest(outputs=outputs), self.assertRaises(ValueError):
                    module.validate_output_contract(outputs)

    def test_receipt_binds_input_bytes_used_for_parsing(self):
        numpy = types.ModuleType('numpy')
        numpy.__version__ = 'stub'
        ort = types.ModuleType('onnxruntime')
        ort.__version__ = 'stub'
        session = mock.Mock()
        session.get_outputs.return_value = [types.SimpleNamespace(name='last_hidden_state', type='tensor(float)', shape=['batch_size', 'sequence_length', 384])]
        session.get_inputs.return_value = [types.SimpleNamespace(name=n, type='tensor(int64)', shape=['batch', 'sequence']) for n in ('input_ids', 'attention_mask', 'token_type_ids')]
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
                old_artifact_read = module.read_bounded_artifact
                def changing_artifact_read(path, limit):
                    data = old_artifact_read(path, limit)
                    path.write_bytes(b'replaced')
                    return data
                def changing_read(path):
                    data = old_read(path)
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
                with mock.patch.object(Path, 'open', replacing_open), mock.patch.object(module, 'read_inputs', wraps=module.read_inputs) as parse, mock.patch.object(module, 'read_bounded_artifact', changing_artifact_read), mock.patch.object(Path, 'read_bytes', changing_read), mock.patch.object(module, 'MODEL_SHA', hashlib.sha256(b'model-original').hexdigest()), mock.patch.object(module, 'TOKENIZER_SHA', hashlib.sha256(b'tokenizer-original').hexdigest()), mock.patch.object(sys, 'argv', args), mock.patch('builtins.range', return_value=[]):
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

    def test_bounded_artifact_rejects_large_file_fifo_and_symlink(self):
        import os
        numpy = types.ModuleType('numpy')
        ort = types.ModuleType('onnxruntime')
        tokenizers = types.ModuleType('tokenizers')
        tokenizers.Tokenizer = mock.Mock()
        with mock.patch.dict(sys.modules, {'numpy': numpy, 'onnxruntime': ort, 'tokenizers': tokenizers}):
            sys.modules.pop('minilm_vectors', None)
            module = importlib.import_module('minilm_vectors')
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'artifact'
                path.write_bytes(b'abc')
                self.assertEqual(module.read_bounded_artifact(path, 3), b'abc')
                with self.assertRaises(ValueError):
                    module.read_bounded_artifact(path, 2)
                original_fstat = os.fstat
                def grow_after_stat(fd):
                    info = original_fstat(fd)
                    with path.open('ab') as output:
                        output.write(b'd')
                    return info
                with mock.patch.object(module.os, 'fstat', side_effect=grow_after_stat):
                    with self.assertRaises(ValueError):
                        module.read_bounded_artifact(path, 3)
                path.unlink()
                os.mkfifo(path)
                with self.assertRaises(ValueError):
                    module.read_bounded_artifact(path, 3)
                path.unlink()
                path.symlink_to('missing')
                with self.assertRaises(OSError):
                    module.read_bounded_artifact(path, 3)


if __name__ == '__main__':
    unittest.main()
