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
if "TMPDIR" in os.environ:
    os.environ["HF_HOME"] = str(Path(os.environ["TMPDIR"]) / "huggingface")
    os.environ["XDG_CACHE_HOME"] = str(Path(os.environ["TMPDIR"]) / "cache")
PROMPT = "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:"
QUERY = "What is the capital of France?"
DOCUMENT = "Paris is the capital of France."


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
    result_dir = Path(os.environ["ZEO_RESULT"])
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
        files = ["modules.json", "config_sentence_transformers.json", "config.json",
                 "1_Pooling/config.json", "model.safetensors", "tokenizer.json", "tokenizer_config.json"]
        receipt["model_sha256"] = {name: sha256(args.model_dir / name) for name in files}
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
        query = model.encode([QUERY], prompt_name="query", batch_size=1, convert_to_numpy=True)
        document = model.encode([DOCUMENT], batch_size=1, convert_to_numpy=True)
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
