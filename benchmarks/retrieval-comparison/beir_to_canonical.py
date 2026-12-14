#!/usr/bin/env python3
"""Convert a BEIR corpus, queries and qrels to a frozen canonical JSONL/TSV directory."""
import argparse
import csv
import hashlib
import io
import json
from pathlib import Path

from validate_inputs import identifier, validate


def jsonl(raw, path):
    with io.StringIO(raw.decode('utf-8')) as source:
        for number, line in enumerate(source, 1):
            try:
                row = json.loads(line)
                if not isinstance(row, dict):
                    raise ValueError('expected object')
                yield row
            except (ValueError, TypeError) as error:
                raise ValueError(f'{path}:{number}: {error}') from error


def convert(corpus, queries, qrels, out):
    sources = {name: path.read_bytes() for name, path in [('corpus', corpus), ('queries', queries), ('qrels', qrels)]}
    # mkdir is exclusive: never replace an existing dataset or an earlier failed attempt.
    out.mkdir()
    corpus_digest = hashlib.sha256()
    with (out / 'corpus.jsonl').open('xb') as dest, (out / 'documents.txt').open('x', encoding='utf-8') as ids:
        for row in jsonl(sources['corpus'], corpus):
            did, title, text = row.get('_id'), row.get('title', ''), row.get('text')
            if not isinstance(did, str) or not identifier(did) or not isinstance(title, str) or not isinstance(text, str):
                raise ValueError('invalid corpus ID, title or text')
            encoded = (json.dumps({'id': did, 'title': title, 'text': text}, ensure_ascii=False) + '\n').encode('utf-8')
            dest.write(encoded)
            corpus_digest.update(encoded)
            ids.write(did + '\n')
    with io.StringIO(sources['qrels'].decode('utf-8'), newline='') as source:
        reader = csv.reader(source, delimiter='\t')
        if next(reader, None) != ['query-id', 'corpus-id', 'score']:
            raise ValueError('unexpected BEIR qrels header')
        qrel_rows = list(reader)
    if any(len(row) != 3 for row in qrel_rows):
        raise ValueError('invalid BEIR qrels row')
    selected = {row[0] for row in qrel_rows}
    with (out / 'queries.tsv').open('x', encoding='utf-8') as dest:
        for row in jsonl(sources['queries'], queries):
            qid, text = row.get('_id'), row.get('text')
            if not isinstance(qid, str) or not identifier(qid) or not isinstance(text, str) or not text.strip() or '\n' in text or '\r' in text or '\t' in text:
                raise ValueError('invalid query ID or text')
            if qid in selected:
                dest.write(f'{qid}\t{text}\n')
    with (out / 'qrels.tsv').open('x', encoding='utf-8') as dest:
        for row in qrel_rows:
            dest.write('\t'.join(row) + '\n')
    receipt = validate(out / 'documents.txt', out / 'queries.tsv', out / 'qrels.tsv')
    receipt['source_sha256'] = {name: hashlib.sha256(raw).hexdigest() for name, raw in sources.items()}
    receipt['corpus_sha256'] = corpus_digest.hexdigest()
    (out / 'manifest.json').write_text(json.dumps(receipt, indent=2, sort_keys=True) + '\n', encoding='utf-8')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('corpus', 'queries', 'qrels', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    a = p.parse_args()
    try:
        convert(a.corpus, a.queries, a.qrels, a.out)
    except (ValueError, OSError, UnicodeError) as error:
        p.exit(1, f'conversion failed (output may be incomplete): {error}\n')


if __name__ == '__main__':
    main()
