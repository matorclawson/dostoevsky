import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from verify_minilm_receipt import MODEL_SHA, TOKENIZER_SHA, read_bounded, strict_json, verify


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


class ReceiptTest(unittest.TestCase):
    def test_bounded_reads_reject_special_and_growing_files(self):
        import os
        from unittest import mock
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'file'
            path.write_bytes(b'1234')
            self.assertEqual(read_bounded(path, 4), b'1234')
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                read_bounded(path, 3)
            original_fstat = os.fstat
            def grow(fd):
                info = original_fstat(fd)
                path.write_bytes(b'12345')
                return info
            with mock.patch('verify_minilm_receipt.os.fstat', side_effect=grow):
                with self.assertRaisesRegex(ValueError, 'exceeds size limit'):
                    read_bounded(path, 4)
            path.unlink()
            os.mkfifo(path)
            with self.assertRaisesRegex(ValueError, 'bounded regular file'):
                read_bounded(path, 4)
            path.unlink()
            target = Path(directory) / 'target'
            target.write_bytes(b'1234')
            path.symlink_to(target)
            with self.assertRaises(OSError):
                read_bounded(path, 4)

    def test_ambiguous_json_rejected(self):
        self.assertEqual(strict_json(b'{"outer":{"value":1}}'), {'outer': {'value': 1}})
        for raw in (b'{"a":1,"a":2}', b'{"outer":{"a":1,"a":2}}',
                    b'{"a":NaN}', b'{"a":Infinity}', b'{"a":-Infinity}'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                strict_json(raw)


    def test_ids_must_match_sources_even_if_receipt_matches_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / 'output'
            output.mkdir()
            sources = {'corpus': b'{"id":"d1","title":"","text":"one"}\n{"id":"d2","title":"","text":"two"}\n', 'documents': b'd1\nd2\n',
                       'queries': b'q1\tquery\n'}
            for name, raw in sources.items():
                (root / name).write_bytes(raw)
            def batch(group, ids):
                names = ('input_ids', 'attention_mask', 'token_type_ids')
                return {'group': group, 'ids': ids,
                        'inputs': {name: [[1, 1] if name == 'attention_mask' else [1, 2] for _ in ids] for name in names},
                        'input_metadata': {name: {'dtype': 'int64', 'shape': [len(ids), 2]} for name in names}}
            good_batches = [batch('document', ['d1', 'd2']), batch('query', ['q1'])]
            trace = json.dumps({'batch_size': 2, 'batches': good_batches}).encode()
            (output / 'input-trace.json').write_bytes(trace)
            def write_receipt(document_ids, query_ids):
                counts = {}
                for label, ids in [('document', document_ids), ('query', query_ids)]:
                    raw = b''.join((json.dumps({'id': i, 'vector': [1.0] + [0.0] * 383}) + '\n').encode() for i in ids)
                    (output / (label + '-vectors.jsonl')).write_bytes(raw)
                    counts[label] = {'rows': len(ids), 'sha256': sha(raw)}
                (root / 'receipt').write_text(json.dumps({'model_sha256': MODEL_SHA, 'tokenizer_sha256': TOKENIZER_SHA, 'source_sha256': {k: sha(v) for k, v in sources.items()},
                    'counts': counts, 'batch_size': 2, 'input_trace_sha256': sha(trace),
                    'max_tokens': 256, 'document_text': 'title + newline + text',
                    'pooling': 'attention-masked mean then L2 normalize'}))
            def check():
                return verify(root / 'receipt', root / 'corpus', root / 'documents', root / 'queries', output)
            write_receipt(['d1', 'd2'], ['q1'])
            self.assertEqual(check()['status'], 'consistent')
            for field, invalid in (('max_tokens', 128), ('max_tokens', 256.0),
                                   ('document_text', 'text'), ('pooling', 'mean')):
                for missing in (False, True):
                    receipt = json.loads((root / 'receipt').read_text())
                    if missing:
                        del receipt[field]
                    else:
                        receipt[field] = invalid
                    (root / 'receipt').write_text(json.dumps(receipt))
                    with self.subTest(field=field, missing=missing), self.assertRaisesRegex(ValueError, 'settings differ'):
                        check()
                    write_receipt(['d1', 'd2'], ['q1'])
            for invalid_count in (True, 1.0, '1'):
                receipt = json.loads((root / 'receipt').read_text())
                receipt['counts']['query']['rows'] = invalid_count
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.subTest(rows=invalid_count), self.assertRaisesRegex(ValueError, 'row count'):
                    check()
                write_receipt(['d1', 'd2'], ['q1'])
            for field in ('model_sha256', 'tokenizer_sha256'):
                for value in (None, '0' * 64):
                    receipt = json.loads((root / 'receipt').read_text())
                    if value is None:
                        del receipt[field]
                    else:
                        receipt[field] = value
                    (root / 'receipt').write_text(json.dumps(receipt))
                    with self.subTest(field=field, value=value), self.assertRaisesRegex(ValueError, 'identity differs'):
                        check()
                    write_receipt(['d1', 'd2'], ['q1'])
            for documents, queries in [(['d1'], ['q1']), (['d2', 'd1'], ['q1']),
                                        (['d1', 'd1'], ['q1']), (['d1', 'd2'], ['q2'])]:
                write_receipt(documents, queries)
                with self.assertRaises(ValueError):
                    check()
            for bad_corpus in (b'{"id":"d2","title":"","text":"two"}\n',
                               b'{"id":"d1","title":""}\n'):
                write_receipt(['d1', 'd2'], ['q1'])
                (root / 'corpus').write_bytes(bad_corpus)
                receipt = json.loads((root / 'receipt').read_text())
                receipt['source_sha256']['corpus'] = sha(bad_corpus)
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.assertRaises(ValueError):
                    check()
            (root / 'corpus').write_bytes(sources['corpus'])
            write_receipt(['d1', 'd2'], ['q1'])
            # A matching hash must not make a duplicate-key corpus or vector unambiguous.
            bad_corpus = b'{"id":"wrong","id":"d1","title":"","text":"one"}\n{"id":"d2","title":"","text":"two"}\n'
            (root / 'corpus').write_bytes(bad_corpus)
            receipt = json.loads((root / 'receipt').read_text())
            receipt['source_sha256']['corpus'] = sha(bad_corpus)
            (root / 'receipt').write_text(json.dumps(receipt))
            with self.assertRaisesRegex(ValueError, 'duplicate JSON key'):
                check()
            (root / 'corpus').write_bytes(sources['corpus'])
            write_receipt(['d1', 'd2'], ['q1'])
            raw = (b'{"id":"wrong","id":"q1","vector":[' + b'1,' + b'0,' * 382 + b'0]}\n')
            (output / 'query-vectors.jsonl').write_bytes(raw)
            receipt = json.loads((root / 'receipt').read_text())
            receipt['counts']['query']['sha256'] = sha(raw)
            (root / 'receipt').write_text(json.dumps(receipt))
            with self.assertRaisesRegex(ValueError, 'duplicate JSON key'):
                check()
            write_receipt(['d1', 'd2'], ['q1'])
            for bad_trace in (b'{"batch_size":1,"batches":[]}',
                              b'{"batch_size":true,"batches":[]}',
                              b'{"batch_size":2,"batch_size":2,"batches":[]}'):
                (output / 'input-trace.json').write_bytes(bad_trace)
                receipt = json.loads((root / 'receipt').read_text())
                receipt['input_trace_sha256'] = sha(bad_trace)
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.subTest(trace=bad_trace), self.assertRaises(ValueError):
                    check()
            single_batches = [batch('document', ['d1']), batch('document', ['d2']), batch('query', ['q1'])]
            single_trace = json.dumps({'batch_size': 1, 'batches': single_batches}).encode()
            (output / 'input-trace.json').write_bytes(single_trace)
            receipt = json.loads((root / 'receipt').read_text())
            receipt['batch_size'] = 1
            receipt['input_trace_sha256'] = sha(single_trace)
            (root / 'receipt').write_text(json.dumps(receipt))
            with self.assertRaisesRegex(ValueError, 'batch size must both be 2'):
                check()
            write_receipt(['d1', 'd2'], ['q1'])
            for batches in ([], [{'group': 'document', 'ids': ['d2', 'd1']},
                                  {'group': 'query', 'ids': ['q1']}],
                            [{'group': 'query', 'ids': ['d1', 'd2']},
                             {'group': 'query', 'ids': ['q1']}],
                            [good_batches[0], None]):
                bad_trace = json.dumps({'batch_size': 2, 'batches': batches}).encode()
                (output / 'input-trace.json').write_bytes(bad_trace)
                receipt = json.loads((root / 'receipt').read_text())
                receipt['input_trace_sha256'] = sha(bad_trace)
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.subTest(batches=batches), self.assertRaisesRegex(ValueError, 'input trace batch'):
                    check()
            import copy
            for mutation in ('missing', 'ragged', 'bool', 'dtype', 'shape', 'wide', 'range', 'mask', 'empty_mask'):
                batches = copy.deepcopy(good_batches)
                first = batches[0]
                if mutation == 'missing': del first['inputs']['input_ids']
                if mutation == 'ragged': first['inputs']['input_ids'][0].append(3)
                if mutation == 'bool': first['inputs']['input_ids'][0][0] = True
                if mutation == 'dtype': first['input_metadata']['input_ids']['dtype'] = 'int32'
                if mutation == 'shape': first['input_metadata']['input_ids']['shape'] = [2, True]
                if mutation == 'wide': first['inputs']['input_ids'] = [[1] * 257, [1] * 257]
                if mutation == 'range': first['inputs']['input_ids'][0][0] = 2**63
                if mutation == 'mask': first['inputs']['attention_mask'][0][0] = 2
                if mutation == 'empty_mask': first['inputs']['attention_mask'][0] = [0, 0]
                bad_trace = json.dumps({'batch_size': 2, 'batches': batches}).encode()
                (output / 'input-trace.json').write_bytes(bad_trace)
                receipt = json.loads((root / 'receipt').read_text())
                receipt['input_trace_sha256'] = sha(bad_trace)
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.subTest(mutation=mutation), self.assertRaisesRegex(ValueError, 'input trace feed'):
                    check()
            (output / 'input-trace.json').write_bytes(trace)
            write_receipt(['d1', 'd2'], ['q1'])
            for bad in ([1.0], [0.0] * 384, [float('nan')] + [0.0] * 383,
                        [True] + [0.0] * 383):
                raw = (json.dumps({'id': 'q1', 'vector': bad}) + '\n').encode()
                (output / 'query-vectors.jsonl').write_bytes(raw)
                receipt = json.loads((root / 'receipt').read_text())
                receipt['counts']['query']['sha256'] = sha(raw)
                (root / 'receipt').write_text(json.dumps(receipt))
                with self.assertRaises(ValueError):
                    check()


if __name__ == '__main__':
    unittest.main()
