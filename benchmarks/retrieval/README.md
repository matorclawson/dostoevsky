# Retrieval: dostoevsky-mem and Lucene on BrowseComp-Plus

The result is in [docs/benchmarks.md](../../docs/benchmarks.md#retrieval-dostoevsky-mem-and-lucene-on-browsecomp-plus).
This folder holds what it was computed from. Both systems ran on Apple silicon (macOS) at commit `84597fa8`.

## Inputs

| Input | Source | Pin |
|---|---|---|
| Corpus, 100,195 documents | Hugging Face `Tevatron/browsecomp-plus-corpus`, `data/*.parquet` | revision `b27b02bc3e45511b8b82a13e6f90ce761df726f6` |
| Queries, 830 | Hugging Face `Tevatron/browsecomp-plus`, decrypted as BrowseComp-Plus's `scripts_build_index/decrypt_dataset.py` does | revision `144cff8e35b5eaef7e526346aa60774a9deb941f` |
| Judgements | GitHub `texttron/BrowseComp-Plus`, `topics-qrels/qrel_evidence.txt` and `qrel_golds.txt` | sha256 `a6f59497…` and `b875af4a…` |
| Lucene | Anserini 1.7.1 fat jar (Maven Central), Temurin JDK 21.0.13.1+2 | jar sha1 `31846612e0c2754dc521cfad4ababb1109ee919c` |
| Scoring | trec_eval 9.0.8, pyarrow 26.0.1 for the documents | |

`queries.tsv` below is one `id<TAB>query` line per query, with runs of white space in the query collapsed to one space.

## Commands

From a checkout of this repository at `84597fa8`, with `corpus/` holding the parquet files:

```sh
(cd rust && cargo build --release --locked -p dostoevsky-cli)   # Rust 1.97.0
BIN=$PWD/.dev/rust-target/release/dostoevsky
R=benchmarks/retrieval   # the scripts of this folder, copied from a later commit

python3 $R/docs.py corpus "$PWD/bcp" 100195
"$BIN" mem put-many --manifest "$PWD/bcp/manifest.tsv" --store "$PWD/bcp/store"
"$BIN" mem reindex --store "$PWD/bcp/store"
python3 $R/make_run.py --bin "$BIN" --store "$PWD/bcp/store" --queries queries.tsv \
  --out run.mem-k1.2-b0.75.trec --limit 1000 --tag dostoevsky-mem-bm25

python3 $R/jsonl.py bcp/docs bcp/jsonl 100195
java --add-modules jdk.incubator.vector -cp anserini-fatjar.jar io.anserini.index.IndexCollection \
  -collection JsonCollection -input bcp/jsonl -index bcp/lucene \
  -generator DefaultLuceneDocumentGenerator -threads 8 -storePositions -storeDocvectors -storeRaw
java --add-modules jdk.incubator.vector -cp anserini-fatjar.jar io.anserini.search.SearchCollection \
  -index bcp/lucene -topics queries.tsv -topicReader TsvInt -output run.lucene-cut-k1.2-b0.75.trec \
  -bm25 -bm25.k1 1.2 -bm25.b 0.75 -hits 1000 -parallelism 4

for q in evidence golds; do
  trec_eval -q -c -m recall.5,100,1000 -m ndcg_cut.10 qrel_$q.txt run.mem-k1.2-b0.75.trec
done   # the same for every other run file
```

Lucene used its default English analyser (Porter stemming, stopwords removed), for indexing and for queries.

## Variants

| Run | Change |
|---|---|
| `mem-k0.9-b0.4`, `lucene-cut-k0.9-b0.4` | k1 0.9, b 0.4 ([k0.9-b0.4.diff](k0.9-b0.4.diff) for dostoevsky-mem; command options for Lucene) |
| `mem-nostem-k1.2-b0.75` | suffix folding off ([nostem.diff](nostem.diff)) |
| `mem-nocompound-k1.2-b0.75` | compound splitting off ([nocompound.diff](nocompound.diff)) |

The changed builds are for measurement only. The two variants without stems or parts ingest the documents afresh,
because both are written into the index.

## Results files

* [per-query-evidence.tsv](per-query-evidence.tsv) and [per-query-golds.tsv](per-query-golds.tsv): every query, measure and system.
* [intervals.txt](intervals.txt): means, 95% bootstrap intervals and paired differences. Recompute it with
  `python3 intervals.py out.txt per-query-evidence.tsv per-query-golds.tsv`.
* [run-files.sha256](run-files.sha256): digests of the six run files, which are too large to keep here. Its four
  dostoevsky-mem files were written with scores rounded to six decimals. Ordering their tied scores by rank, or any other
  way, changes no per-query value. `make_run.py` now writes full precision, so a new run's digests will differ.

Turning suffix folding off lowered dostoevsky-mem's nDCG@10 and recall@100, by less than its lead over Lucene; turning
compound splitting off changed its means by 0.003 or less. The rest of the difference has not been isolated.

## SQLite FTS5 comparator (script only, no result yet)

`fts5_run.py` writes a run file from SQLite FTS5 `bm25()` (fixed k1 1.2, b 0.75) so it can be scored with the same
`trec_eval` commands. Two rows are planned: `--tokenizer unicode61` (no stemming) and `--tokenizer "porter unicode61"`
(Porter stemming, the stemmer Lucene used above; FTS5 has no stopword removal, so that difference stays). The SQLite version
and the host go in the result's notes. The script was run only on a three-document fixture.
