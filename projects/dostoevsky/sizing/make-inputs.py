#!/usr/bin/env python3
"""Make deterministic synthetic mem put-many inputs from a size list.

Run only in a locked host job with sufficient disk. Output must be a new directory
under ZEO_ROOT. The size list and script must be hashed in the job receipt.
"""
import argparse
import hashlib
import os
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--sizes", type=Path, required=True)
parser.add_argument("--records", type=int, required=True)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument("--content", choices=("zero", "text"), default="zero", help="synthetic payload content; text is not a representative corpus")
args = parser.parse_args()
root = Path(os.environ["ZEO_ROOT"]).resolve(strict=True)
out = args.output.resolve()
if out == root or not out.is_relative_to(root) or args.records < 1:
    parser.error("output must be a new directory under ZEO_ROOT; records must be positive")
# Read and validate exactly the requested prefix before creating anything.
sizes = []
with args.sizes.open(encoding="ascii") as source:
    for line in source:
        if len(sizes) == args.records:
            break
        n = int(line.strip())
        if not 0 <= n <= 1_000_000:
            parser.error("size outside memory record limit")
        sizes.append(n)
if len(sizes) != args.records:
    parser.error("size list is shorter than requested")
out.mkdir(parents=False, exist_ok=False)
payloads = out / "payloads"
payloads.mkdir()
# A shared zero-filled payload per distinct length avoids millions of files. This
# preserves sizes, not content diversity or compressibility of real documents.
info = {}
pattern = b"synthetic memory record: projects, tasks, notes and search terms.\n"
block = bytes(65536) if args.content == "zero" else (pattern * (65536 // len(pattern) + 1))[:65536]
for n in sorted(set(sizes)):
    path = payloads / str(n)
    digest = hashlib.sha256()
    with path.open("xb") as f:
        left = n
        while left:
            data = block[:min(left, len(block))]
            f.write(data)
            digest.update(data)
            left -= len(data)
    info[n] = (path, digest.hexdigest())
with (out / "manifest.tsv").open("x", encoding="utf-8", newline="\n") as manifest:
    for index, n in enumerate(sizes):
        path, digest = info[n]
        manifest.write(f"sizing/fixture/doc-{index}/rev/{digest}\t{digest}\t{path}\t1\tsizing/doc-{index}\n")
print(f"records={len(sizes)} payload_bytes={sum(sizes)} distinct_sizes={len(info)} unique_payload_bytes={sum(info)} content={args.content}")
