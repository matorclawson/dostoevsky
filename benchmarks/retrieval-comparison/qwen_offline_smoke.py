#!/usr/bin/env python3
"""Synthetic Qwen loader smoke; execute only in a controlled gate job."""
import argparse
import hashlib
import importlib.metadata
import json
import os
from pathlib import Path
import sys
import traceback

# Set before importing the Hugging Face libraries. This is not a network sandbox.
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
def gate_directories():
    """Constrain caches and receipts to existing gate-stage directories.

    Environment variables do not authenticate the runner or its lock.
    """
    stage = Path(os.environ["ZEO_STAGE"]).resolve(strict=True)
    scratch = Path(os.environ["TMPDIR"]).resolve(strict=True)
    result = Path(os.environ["ZEO_RESULT"]).resolve(strict=True)
    if not all(p.is_dir() for p in (stage, scratch, result)):
        raise ValueError("gate paths must be directories")
    if scratch != stage / "tmp" or result != stage / "result":
        raise ValueError("scratch and result must be the gate stage directories")
    return scratch, result

PROMPT = "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:"
QUERY = "What is the capital of France?"
DOCUMENT = "Paris is the capital of France."
MODEL_HASHES = {
    "1_Pooling/config.json": "37bf193fa101f19101bfad9c31d3eb0f786e247b7b1e5cb7f007d730eed1ddbd",
    "README.md": "c34d9b7e5a267ad3fdd13227a253686bc90844ff4744a2a6a86c7c905e3d06f3",
    "config.json": "b5bf1f51fc45be473a54718cef92448d90a1be001bf9b9a44b8c7f10a19feaa9",
    "config_sentence_transformers.json": "10667c72ddb772627bf1780cb7f86af8e2ae0032b8c243c731172064105c6961",
    "generation_config.json": "28396d421a2108acce96383f6a7de78008f7f1b17f807958f3c14c51dbfb65fb",
    "merges.txt": "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5",
    "model.safetensors": "0437e45c94563b09e13cb7a64478fc406947a93cb34a7e05870fc8dcd48e23fd",
    "modules.json": "84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf",
    "tokenizer.json": "def76fb086971c7867b829c23a26261e38d9d74e02139253b38aeb9df8b4b50a",
    "tokenizer_config.json": "253153d0738ceb4c668d2eff957714dd2bea0b56de772a9fdccd96cbf517e6a0",
    "vocab.json": "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910",
}


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("model_dir", type=Path)
    parser.add_argument("--max-length", type=int, required=True)
    parser.add_argument("--sentence-transformers-version", required=True)
    parser.add_argument("--transformers-version", required=True)
    parser.add_argument("--torch-version", required=True)
    args = parser.parse_args()
    scratch, result_dir = gate_directories()
    os.environ["HF_HOME"] = str(scratch / "huggingface")
    os.environ["XDG_CACHE_HOME"] = str(scratch / "cache")
    receipt_path = result_dir / "qwen-offline-smoke.json"
    if receipt_path.exists():
        raise FileExistsError(receipt_path)
    receipt = {"status": "failed", "model_dir": str(args.model_dir), "max_length": args.max_length}
    try:
        if args.max_length < 1:
            raise ValueError("max length must be positive")
        expected = {"sentence-transformers": args.sentence_transformers_version,
                    "transformers": args.transformers_version, "torch": args.torch_version}
        receipt["versions"] = {name: importlib.metadata.version(name) for name in expected}
        if receipt["versions"] != expected:
            raise ValueError("installed versions do not match requested versions")
        receipt["model_sha256"] = {}
        for name, expected_hash in MODEL_HASHES.items():
            observed = sha256(args.model_dir / name)
            receipt["model_sha256"][name] = observed
            if observed != expected_hash:
                raise ValueError(f"model hash mismatch: {name}")
        import torch
        from sentence_transformers import SentenceTransformer

        model = SentenceTransformer(str(args.model_dir.resolve()), device="cpu", local_files_only=True,
                                    model_kwargs={"torch_dtype": torch.float32})
        model.max_seq_length = args.max_length
        if model.prompts.get("query") != PROMPT or model.prompts.get("document") != "":
            raise ValueError("model prompts differ from expected bytes")
        if model.default_prompt_name is not None:
            raise ValueError("unexpected default prompt")
        tokenizer = model.tokenizer
        receipt["preprocessing"] = {
            "query_utf8_hex": (PROMPT + QUERY).encode("utf-8").hex(),
            "document_utf8_hex": DOCUMENT.encode("utf-8").hex(),
            "padding_side": tokenizer.padding_side, "truncation_side": tokenizer.truncation_side,
            "max_seq_length": model.max_seq_length, "batch_size": 1,
            "requested_dtype": "float32", "parameter_dtype": str(next(model.parameters()).dtype),
        }
        if next(model.parameters()).dtype != torch.float32:
            raise ValueError("model parameter dtype differs from requested float32")
        seen = []
        original_tokenize = model.tokenize

        def capture_tokenize(texts, *positional, **keywords):
            seen.append(list(texts))
            return original_tokenize(texts, *positional, **keywords)

        model.tokenize = capture_tokenize
        query = model.encode([QUERY], prompt_name="query", batch_size=1, convert_to_numpy=True)
        document = model.encode([DOCUMENT], batch_size=1, convert_to_numpy=True)
        receipt["tokenizer_inputs_utf8_hex"] = [[text.encode("utf-8").hex() for text in batch] for batch in seen]
        if seen != [[PROMPT + QUERY], [DOCUMENT]]:
            raise ValueError("actual tokenizer inputs differ from expected query and document")
        import numpy as np
        vectors = np.concatenate([query, document], axis=0)
        norms = np.linalg.norm(vectors, axis=1)
        receipt["shape"] = list(vectors.shape)
        receipt["norms"] = [float(n) if np.isfinite(n) else None for n in norms]
        if vectors.shape != (2, 1024) or not np.isfinite(vectors).all() or not np.allclose(norms, 1, atol=1e-4):
            raise ValueError("invalid vector shape, values or norms")
        receipt["status"] = "passed"
    except Exception:
        receipt["error"] = traceback.format_exc()
    with receipt_path.open("x", encoding="utf-8") as output:
        json.dump(receipt, output, indent=2, sort_keys=True, allow_nan=False)
        output.write("\n")
    return 0 if receipt["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
