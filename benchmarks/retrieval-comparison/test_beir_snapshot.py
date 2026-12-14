#!/usr/bin/env python3
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from beir_to_canonical import convert


class SourceSnapshotTest(unittest.TestCase):
    def test_manifest_hashes_bytes_used_after_source_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            corpus, queries, qrels = (root / name for name in ('corpus', 'queries', 'qrels'))
            original = b'{"_id":"d1","text":"original"}\n'
            corpus.write_bytes(original)
            queries.write_bytes(b'{"_id":"q1","text":"query"}\n')
            qrels.write_bytes(b'query-id\tcorpus-id\tscore\nq1\td1\t1\n')
            read_bytes = Path.read_bytes

            def changed_after_read(path):
                raw = read_bytes(path)
                if path == corpus:
                    corpus.write_bytes(b'{"_id":"d1","text":"changed"}\n')
                return raw

            out = root / 'out'
            old_open = Path.open
            class ReplacingWriter:
                def __init__(self, path, stream):
                    self.path, self.stream = path, stream
                def __enter__(self):
                    return self.stream.__enter__()
                def __exit__(self, *exc):
                    result = self.stream.__exit__(*exc)
                    self.path.write_bytes(b'replaced')
                    return result
            def replacing_open(path, *args, **kwargs):
                stream = old_open(path, *args, **kwargs)
                if path == out / 'corpus.jsonl' and args and args[0] == 'xb':
                    return ReplacingWriter(path, stream)
                return stream
            with patch.object(Path, 'open', replacing_open), patch.object(Path, 'read_bytes', changed_after_read):
                convert(corpus, queries, qrels, out)
            manifest = json.loads((out / 'manifest.json').read_text())
            self.assertEqual(manifest['source_sha256']['corpus'], hashlib.sha256(original).hexdigest())
            generated = (json.dumps({'id': 'd1', 'title': '', 'text': 'original'}, ensure_ascii=False) + '\n').encode('utf-8')
            self.assertEqual(manifest['corpus_sha256'], hashlib.sha256(generated).hexdigest())
            self.assertEqual((out / 'corpus.jsonl').read_bytes(), b'replaced')


if __name__ == '__main__':
    unittest.main()
