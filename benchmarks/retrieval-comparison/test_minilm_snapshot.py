import hashlib
import importlib
import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock


class SnapshotTest(unittest.TestCase):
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
                old_read = Path.read_bytes
                def changing_read(path):
                    data = old_read(path)
                    if path == corpus:
                        path.write_bytes(b'{"id":"d","title":"","text":"changed"}\n')
                    return data
                args = ['minilm_vectors', '--corpus', str(corpus), '--documents', str(documents), '--queries', str(queries), '--model-dir', str(root), '--out', str(root / 'out')]
                with mock.patch.object(module, 'read_inputs', wraps=module.read_inputs) as parse, mock.patch.object(Path, 'read_bytes', changing_read), mock.patch.object(module, 'sha', return_value=module.MODEL_SHA), mock.patch.object(module, 'TOKENIZER_SHA', module.MODEL_SHA), mock.patch.object(sys, 'argv', args), mock.patch('builtins.range', return_value=[]):
                    module.main()
                self.assertEqual(parse.call_args.args[0], original)
                receipt = json.loads((root / 'out' / 'receipt.json').read_text())
                self.assertEqual(receipt['source_sha256']['corpus'], hashlib.sha256(original).hexdigest())
                self.assertNotEqual(receipt['source_sha256']['corpus'], hashlib.sha256(corpus.read_bytes()).hexdigest())


if __name__ == '__main__':
    unittest.main()
