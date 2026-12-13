# Strong embedding candidate — 13 December 2026

Candidate for the Architect-requested additional dense baseline: [Qwen/Qwen3-Embedding-0.6B](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B), repository revision `97b0c614be4d77ee51c0cef4e5f07c00f9eb65b3`. The publisher identifies it as a 0.6B parameter, instruction-aware embedding model with up to 1,024 dimensions and an Apache-2.0 license. Its model card reports retrieval evaluations; these are publisher-reported results, not verification on our datasets or proof of current leaderboard rank. The small version is a feasibility choice for the operator's constrained hosts, not a claim that it is the strongest available model.

The Hugging Face model API with `blobs=true`, queried 13 December 2026, reports `model.safetensors` size 1,191,586,416 bytes and LFS SHA-256 `0437e45c94563b09e13cb7a64478fc406947a93cb34a7e05870fc8dcd48e23fd`; `tokenizer.json` size 11,423,705 bytes and LFS SHA-256 `def76fb086971c7867b829c23a26261e38d9d74e02139253b38aeb9df8b4b50a`. These were initially remote metadata; local verification is recorded below. Repository revision pins the other files; loader completeness remains to be checked. Record runtime and dependency versions, license text, pooling, padding, tokenization, truncation and query instruction, dimensions, normalization, precision, batch size and hardware before use; pin the exact query instruction rather than tuning on test.

## Local acquisition

Downloaded the 11 listed runtime and card files from the pinned revision to `/Volumes/ZeoWorkCS/zeo/work/dostoevsky-benchmarks/inputs/qwen3-embedding-0.6b-97b0c614`. A second read verified lengths and LFS SHA-256 for large files and Git blob IDs for non-LFS files against the revision API. The first verifier incorrectly compared an LFS pointer's Git blob ID with the downloaded content and reported a mismatch; the corrected verifier uses the LFS content hash and passed. SHA-256 inventory:

```text
37bf193fa101f19101bfad9c31d3eb0f786e247b7b1e5cb7f007d730eed1ddbd  1_Pooling/config.json
c34d9b7e5a267ad3fdd13227a253686bc90844ff4744a2a6a86c7c905e3d06f3  README.md
b5bf1f51fc45be473a54718cef92448d90a1be001bf9b9a44b8c7f10a19feaa9  config.json
10667c72ddb772627bf1780cb7f86af8e2ae0032b8c243c731172064105c6961  config_sentence_transformers.json
28396d421a2108acce96383f6a7de78008f7f1b17f807958f3c14c51dbfb65fb  generation_config.json
8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5  merges.txt
0437e45c94563b09e13cb7a64478fc406947a93cb34a7e05870fc8dcd48e23fd  model.safetensors
84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf  modules.json
def76fb086971c7867b829c23a26261e38d9d74e02139253b38aeb9df8b4b50a  tokenizer.json
253153d0738ceb4c668d2eff957714dd2bea0b56de772a9fdccd96cbf517e6a0  tokenizer_config.json
ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910  vocab.json
```

The repository's `.gitattributes` was not downloaded; the card labels Apache-2.0 but no separate license file was present in the revision listing. Obtain and preserve applicable license text and attribution, and validate the loader's complete file requirements. Hash agreement does not establish safe execution, runtime feasibility or output reproducibility.

The [Apache License 2.0 text](https://www.apache.org/licenses/LICENSE-2.0.txt) was subsequently saved alongside the model as `APACHE-2.0.txt`, 11,358 bytes, SHA-256 `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30`. The publisher's card states the license; preserving this generic text does not establish that the model contains no additional attribution or notice obligations. Verify those and the exact loader dependencies before distribution or use.

## Preprocessing proposal

Inspection of the verified `config_sentence_transformers.json` identifies the built-in query prompt as the exact UTF-8 string `Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:`; the document prompt is empty. The pooling configuration specifies 1,024-dimensional last-token pooling and the module list includes a Normalize module. For both vector engines propose this same query prompt, empty document prompt, last-token pooling and normalized full 1,024-dimensional vectors, using identical document text and shared vector artifacts. Record the exact input bytes and prompt concatenation behavior, special tokens, truncation length and direction, padding side, numerical precision, software and hardware before generating vectors. The verified revision lists no `2_Normalize` file although `modules.json` names that module: establish whether the pinned loader can instantiate it from this file set via offline loading rather than assuming completeness. Exact runtime versions, fixed truncation and dtype remain to be selected before any evaluation; no inference has run and these proposals do not freeze a test configuration.

Use identical generated vectors and query preprocessing for Qdrant and Chroma, and retain MiniLM as the previously specified separate baseline. Account for model and client memory, disk, embedding generation and query embedding latency, including whether the model can coexist with each service inside the same small-host resource envelope. If external precomputation is needed, report it separately and do not claim a complete same-host text-to-results measurement. Actual Linux feasibility, file hashes, versions, prompt and vector reproducibility remain unverified. This candidate is not a completed model pin or benchmark result; do not substitute a model silently if it cannot run.

## Normalize loader investigation

As a candidate for a reproducible runtime, inspected Sentence Transformers v5.1.2, whose upstream tag resolves to commit `dfcbbd93056c6292ee6a245c0740683a270df0b1`. In that revision, [`SentenceTransformer._load_sbert_model`](https://github.com/UKPLab/sentence-transformers/blob/dfcbbd93056c6292ee6a245c0740683a270df0b1/sentence_transformers/SentenceTransformer.py) dispatches a module with a multi-parameter `load` signature directly to `module_class.load`, passing its subfolder. [`Normalize.load`](https://github.com/UKPLab/sentence-transformers/blob/dfcbbd93056c6292ee6a245c0740683a270df0b1/sentence_transformers/models/Normalize.py) accepts `*args, **kwargs` and returns a new instance without reading files; its forward operation applies L2 normalization. This source inspection indicates that the absent `2_Normalize` directory itself need not prevent that version from constructing this module. It does not establish that the other model files or dependencies are complete, that the model loads offline, or that this runtime fits the Linux hosts. The version is a candidate, not a locked dependency: select and hash the full environment and verify offline loading and outputs under resource controls before using it.

## Publisher usage constraints and smoke acceptance

The locally verified card at the pinned model revision specifies Transformers >=4.51.0 and Sentence Transformers >=2.7.0; these are lower bounds, not a dependency lock. The model's `default_prompt_name` is null, so the publisher explicitly calls `encode(..., prompt_name="query")` for queries and `encode(...)` for documents. A plain query `encode` would not select the stored query instruction by default. The stored instruction contains an actual newline immediately before `Query:` and no space after the colon. Pooling includes the prompt. The card's separate Transformers example uses left padding and 8,192-token truncation; that example does not establish the settings or memory feasibility of a future Sentence Transformers run.

Before any evaluation, the offline smoke must record and check the selected package versions and artifact hashes, explicitly exercise the query prompt and document path on synthetic text, verify finite 1,024-dimensional approximately unit-length outputs, and record tokenizer padding, truncation, maximum length, dtype and batch size. Compare the constructed query bytes to the stored prompt concatenated with the synthetic query and retain any failure. These are smoke acceptance checks, not a claim that the model is loaded, a guarantee of retrieval quality, or a frozen benchmark configuration.

`qwen_offline_smoke.py` prepares this synthetic check for a controlled gate job: it requests local-only loading, verifies explicitly supplied versions and model prompt configuration, checks the eleven retained model files against the inventory above, records preprocessing, captures the text passed to the model's tokenization entry point, and checks vector shape and norms. It writes a success or caught-failure receipt to `$ZEO_RESULT`; its offline environment variables are not a network sandbox. Additional files that a loader might consume and all dependency artifacts still need independent pinning and checking. Local missing-dependency and simulated altered-hash exercises produced the expected failure receipts; no model load, tokenizer capture or inference has been tested. Use only after Linux job controls and a complete runtime are established.

## Linux runtime candidates

A read-only tests-03 check reported CPython 3.14.4, aarch64 and glibc 2.43; this is a snapshot, not an archived gate inventory or an interpreter artifact pin. PyPI release metadata was inspected for a possible Python 3.14 stack. It lists the following candidate wheel hashes and sizes (metadata only, not downloaded or locally verified):

| Candidate wheel | Bytes | SHA-256 |
| --- | ---: | --- |
| `sentence_transformers-5.1.2-py3-none-any.whl` | 488,009 | `724ce0ea62200f413f1a5059712aff66495bc4e815a1493f7f9bca242414c333` |
| `transformers-4.57.1-py3-none-any.whl` | 11,990,925 | `b10d05da8fa67dc41644dbbf9bc45a44cb86ae33da8f9295f5fbf5b7890bd267` |
| `torch-2.9.1-cp314-cp314-manylinux_2_28_aarch64.whl` | 104,134,804 | `19d144d6b3e29921f1fc70503e9f2fc572cde6a5115c0c0de2f7ca8b1483e8b6` |

Sources: PyPI metadata for [Sentence Transformers 5.1.2](https://pypi.org/pypi/sentence-transformers/5.1.2/json), [Transformers 4.57.1](https://pypi.org/pypi/transformers/4.57.1/json), and [PyTorch 2.9.1](https://pypi.org/pypi/torch/2.9.1/json). The candidate versions satisfy the top-level Sentence Transformers metadata ranges and the model card's minimum Transformers version; that does not prove their compatibility, available transitive wheels, a CPU-only installation, or fit on these hosts. PyPI's [PyTorch 2.8.0 metadata](https://pypi.org/pypi/torch/2.8.0/json) lists no CPython 3.14 aarch64 wheel, so do not assume the earlier release fits this interpreter. Resolve and hash the full dependency closure for the actual host/interpreter, verify the downloaded artifacts, test installation and offline loading under resource controls, and record failures before adopting any runtime.

The three candidate wheels were subsequently downloaded to `/Volumes/ZeoWorkCS/zeo/work/dostoevsky-benchmarks/inputs/runtime-cp314-candidates-20261213`; their local sizes and SHA-256 values match the table and PyPI metadata. The first acquisition invocation used a mistyped expected Transformers digest and stopped before downloading that wheel; the corrected check matched the digest already recorded in the table and downloaded and verified the remaining wheels. These three artifacts are not a complete dependency closure, installation, compatibility test or approved runtime.
