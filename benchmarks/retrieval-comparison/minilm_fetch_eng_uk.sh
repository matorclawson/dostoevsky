#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
available=$(df -Pk "$root" | awk 'NR==2 {print $4}')
test "$available" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp"
revision=1110a243fdf4706b3f48f1d95db1a4f5529b4d41
base="https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/$revision"
mkdir -p model/onnx model/1_Pooling
for file in onnx/model.onnx tokenizer.json tokenizer_config.json config.json sentence_bert_config.json modules.json 1_Pooling/config.json README.md; do
  curl -fsSL --retry 2 "$base/$file" -o "model/$file"
done
echo '6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452  model/onnx/model.onnx' | shasum -a 256 -c -
shasum -a 256 -c minilm-artifacts.sha256
shasum -a 256 model/onnx/model.onnx model/tokenizer.json model/tokenizer_config.json model/config.json model/sentence_bert_config.json model/modules.json model/1_Pooling/config.json model/README.md > model.sha256
df -g "$root" > disk-after.txt
echo 'MiniLM model artifacts fetched and hashed'
